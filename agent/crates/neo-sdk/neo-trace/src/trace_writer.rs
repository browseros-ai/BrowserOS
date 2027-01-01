//! The one writer task, and the [`TraceSink`] the dispatcher talks to.
//!
//! The dispatcher's hooks are synchronous and must never wait on disk, so every event is a
//! channel send. The writer takes the first event, gathers more for up to `batch_window` (or
//! `batch_max` events), bounds their values, and commits them in one transaction. After the commit it
//! answers sweep and flush commands in the batch, then publishes the committed events to
//! subscribers (the service API's SSE).
//!
//! Backpressure: if the disk stalls and the backlog passes `max_backlog`, operation events are
//! dropped and counted as the run's `trace_gaps` (which make its effects `unknown`). Run
//! lifecycle events, sweeps and flushes are never dropped.
//!
//! Run and operation events name the run's task, and operation events the target tab, so the
//! SSE route filters by either without a store read. The writer learns a run's task at its start
//! and keeps it with the open run until the run's end, which is never dropped, so the map
//! cannot grow without bound in a live process.
//!
//! Input visibility follows the record lifecycle: an operation's arguments and notes appear
//! with its end, and a run's code and host data appear with the run's end. Start rows expose
//! identity and state only. Readers of the rows and SSE events rely on this deferral; writing
//! input earlier would also change what interrupted or dropped-end records retain.
//!
//! Raw input stays in this task's memory while its record is open, bounded at ingress to the
//! same maxima storage can use (`RedactionLimits`, `trace.valueBytes` up to 256 KiB) and then
//! by `max_open_runs`, `max_open_run_bytes` and `unfinished_run_ttl`; a run still open past the
//! TTL, or displaced by the caps, is finalized with a `Timeout` row and a `run_abandoned` error
//! instead of disappearing. An operation whose end never arrives keeps no stored input or notes;
//! a run with no end keeps no stored code or host data. An operation's notes become final with
//! its end, so readers of `operation.ended` see the complete bounded list.
//!
//! Queue bounds: `max_backlog` counts queued commands, `max_backlog_bytes` estimates their
//! payload bytes (`max_event_bytes` bounds one operation event). Over either budget optional
//! operation payloads (arguments, results, notes) are shed first and then the operation event,
//! counted per run as a gap; lifecycle events are never dropped. `NEO_TRACE_BOUNDS=legacy`
//! disables these bounds (and the bounded screenshot queue) until a specific knob re-enables
//! one, while keeping every counter.
//!
//! Screenshots: the writer decides and accounts, and the camera only takes pictures. This task
//! is the one that sees each operation's start (effect, tab) and end (outcome, error owner) in
//! order, so it applies the rule (`screenshot_rule`), makes a `ShotJob` per screenshot, and
//! counts each run's unanswered jobs. It also sees each answer in order with the run's end, so
//! the rule knows which of a run's jobs are still out when the run ends: a tab with one out
//! gets no run-end shot of its own. A batch's jobs go to the camera only after the batch
//! commits, so no job names an operation whose end is not on disk. Each answer comes back on
//! the command queue and is stored in a later batch, so no JPEG I/O happens in a transaction.
//! An answer comes off its run's count only when its batch commits, and a batch that rolls back
//! hands its answers to the next batch: a lost answer would hold its run incomplete for good,
//! and one counted twice would complete its run while a job is still out.
//! `runs.complete` has this one writer: it is set in the batch that ends a run with nothing
//! pending, or in the batch that stores its last answer, and `RunComplete` follows the commit.
//! Computed anywhere else, it would race the end row: a reader could see "ended, nothing
//! pending" before the run-end jobs existed.

use crate::screenshot_rule::{self, TouchedTabs};
use crate::storage::{
    OperationEndRow, OperationStartRow, RunCode, RunEndRow, RunStartRow, TraceBatch,
};
use crate::trace_store::{self, RetentionPolicy, Swept};
use crate::{
    Delivery, Effect, EpochMillis, ErrorOwner, ErrorRecord, OperationEnded, OperationId,
    OperationKind, OperationReached, OperationStarted, Outcome, RecordPolicy, RedactionLimits,
    Redactor, RunEffects, RunEnded, RunId, RunStarted, RunStatus, Screenshots, Shot, ShotAnswer,
    ShotJob, ShotQueue, TaskId, TraceError, TraceStore, Truncation, Values,
};
use browseros_core::TabId;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::mem;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::time::{Instant as TimerInstant, MissedTickBehavior};

/// Raw script kept for an open run; matches the default `RedactionLimits::code`.
const MAX_RAW_CODE_BYTES: usize = 64 * 1024;
/// Raw host data kept for an open run; matches the default `RedactionLimits::host_data`.
const MAX_RAW_HOST_DATA_BYTES: usize = 4 * 1024;
/// Raw operation/run value held until its record ends: the largest `trace.valueBytes` may ask
/// storage to keep, so ingress never holds more than the end could store.
const MAX_RAW_VALUE_BYTES: usize = 256 * 1024;
/// Raw covered-error structure held until the operation ends.
const MAX_RAW_COVER_BYTES: usize = 64 * 1024;
/// Raw message, URL, title or operation name; matches the default `RedactionLimits::text`.
const MAX_RAW_TEXT_BYTES: usize = 2 * 1024;
/// Notes lines kept per operation and bytes per line; matches the default note limits.
const MAX_NOTE_LINES: usize = 64;
/// Per-line note budget before the writer clips at ingress.
const MAX_NOTE_LINE_BYTES: usize = 1024;
/// Runs whose dropped-event counters may sit without an end before the oldest entry is evicted.
const MAX_DROPPED_RUNS: usize = 4096;
const DEFAULT_MAX_BACKLOG_BYTES: usize = 32 * 1024 * 1024;
const DEFAULT_MAX_EVENT_BYTES: usize = 512 * 1024;
const DEFAULT_MAX_OPEN_RUNS: usize = 4096;
const DEFAULT_MAX_OPEN_RUN_BYTES: usize = 32 * 1024 * 1024;
const DEFAULT_UNFINISHED_RUN_TTL_MS: u64 = 17 * 60 * 1000;
const DEFAULT_BROADCAST_CAPACITY: usize = 1024;
const DEFAULT_BROADCAST_BYTES: usize = 16 * 1024 * 1024;

/// Tuning for the writer. [`Default`] is the fixed default claw-sdk runs with, sized for one
/// browser's worth of agents.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WriterConfig {
    /// Most events in one transaction.
    pub batch_max: usize,
    /// How long the writer gathers events after the first before committing.
    pub batch_window: Duration,
    /// Queued events past which operation events are dropped (and counted).
    pub max_backlog: usize,
    /// How long a finished run's exact result is kept to answer a repeat of its request id.
    pub replay_window: Duration,
    /// Keep values off for this writer's lifetime and omit page URLs and titles.
    /// The dispatcher must supply only registered names or its fixed unknown method name.
    pub metadata_only: bool,
    /// Queued event bytes past which optional operation payloads and operation events are shed;
    /// `0` disables the byte budget.
    pub max_backlog_bytes: usize,
    /// Largest estimated payload one operation event may keep before it is shed; `0` disables.
    pub max_event_bytes: usize,
    /// Most runs kept open at once; `0` disables. Older open runs are finalized first.
    pub max_open_runs: usize,
    /// Raw input budget of all open runs in bytes; `0` disables. Oldest open runs are finalized
    /// first, then optional operation arguments are shed under pressure.
    pub max_open_run_bytes: usize,
    /// How long an open run may go without activity before it is finalized as abandoned;
    /// `0` disables the sweep.
    pub unfinished_run_ttl: Duration,
    /// Records retained in the live-event broadcast ring.
    pub broadcast_capacity: usize,
    /// Largest record sent to live subscribers; heavier records are suppressed and counted;
    /// `0` disables the check.
    pub broadcast_bytes: usize,
    /// Whether `NEO_TRACE_BOUNDS=legacy` selected the legacy unbounded defaults; reported at
    /// startup and by [`TraceSink`] accessors.
    pub legacy_bounds: bool,
}

impl Default for WriterConfig {
    fn default() -> Self {
        let legacy = env_string("NEO_TRACE_BOUNDS")
            .is_some_and(|value| value.eq_ignore_ascii_case("legacy"));
        let bounded = !legacy;
        Self {
            batch_max: 64,
            batch_window: Duration::from_millis(5),
            max_backlog: 8192,
            replay_window: Duration::from_secs(10 * 60),
            metadata_only: false,
            max_backlog_bytes: env_bytes("NEO_TRACE_MAX_BACKLOG_BYTES").unwrap_or(if bounded {
                DEFAULT_MAX_BACKLOG_BYTES
            } else {
                0
            }),
            max_event_bytes: env_bytes("NEO_TRACE_MAX_EVENT_BYTES").unwrap_or(if bounded {
                DEFAULT_MAX_EVENT_BYTES
            } else {
                0
            }),
            max_open_runs: env_usize("NEO_TRACE_MAX_OPEN_RUNS").unwrap_or(if bounded {
                DEFAULT_MAX_OPEN_RUNS
            } else {
                0
            }),
            max_open_run_bytes: env_bytes("NEO_TRACE_MAX_OPEN_RUN_BYTES").unwrap_or(if bounded {
                DEFAULT_MAX_OPEN_RUN_BYTES
            } else {
                0
            }),
            unfinished_run_ttl: env_usize("NEO_TRACE_UNFINISHED_RUN_TTL_MS")
                .map(|ms| Duration::from_millis(u64::try_from(ms).unwrap_or(u64::MAX)))
                .unwrap_or(if bounded {
                    Duration::from_millis(DEFAULT_UNFINISHED_RUN_TTL_MS)
                } else {
                    Duration::ZERO
                }),
            broadcast_capacity: env_usize("NEO_TRACE_BROADCAST_CAPACITY")
                .or_else(|| env_usize("NEO_TRACE_EVENT_BROADCAST_CAPACITY"))
                .filter(|&capacity| capacity > 0)
                .unwrap_or(DEFAULT_BROADCAST_CAPACITY),
            broadcast_bytes: env_bytes("NEO_TRACE_BROADCAST_BYTES").unwrap_or(if bounded {
                DEFAULT_BROADCAST_BYTES
            } else {
                0
            }),
            legacy_bounds: legacy,
        }
    }
}

fn env_string(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn env_usize(name: &str) -> Option<usize> {
    let raw = std::env::var(name).ok()?;
    match parse_count(&raw) {
        Some(value) => Some(value),
        None => {
            tracing::warn!(name, value = %raw, "ignoring invalid trace bound");
            None
        }
    }
}

fn env_bytes(name: &str) -> Option<usize> {
    let raw = std::env::var(name).ok()?;
    match parse_bytes(&raw) {
        Some(value) => Some(value),
        None => {
            tracing::warn!(name, value = %raw, "ignoring invalid trace byte bound");
            None
        }
    }
}

fn parse_count(raw: &str) -> Option<usize> {
    raw.trim().parse::<usize>().ok()
}

/// Parses a byte count written plainly or with a binary suffix (`KiB`, `MiB`, `GiB`, `K`, `M`,
/// `G`, `KB`/`MB`/`GB` are accepted as binary multiples too, matching the knobs documented in
/// MiB). `0` means disabled for every byte bound.
fn parse_bytes(raw: &str) -> Option<usize> {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    let suffixes: [(&str, usize); 11] = [
        ("gib", 1024 * 1024 * 1024),
        ("gb", 1024 * 1024 * 1024),
        ("g", 1024 * 1024 * 1024),
        ("mib", 1024 * 1024),
        ("mb", 1024 * 1024),
        ("m", 1024 * 1024),
        ("kib", 1024),
        ("kb", 1024),
        ("k", 1024),
        ("b", 1),
        ("", 1),
    ];
    for (suffix, multiplier) in suffixes {
        let digits = if suffix.is_empty() {
            Some(lower.as_str())
        } else {
            lower.strip_suffix(suffix).map(str::trim_end)
        };
        if let Some(digits) = digits
            && !digits.is_empty()
            && let Ok(count) = digits.parse::<usize>()
        {
            return count.checked_mul(multiplier);
        }
    }
    None
}

impl WriterConfig {
    fn effective_policy(&self, mut policy: RecordPolicy) -> RecordPolicy {
        if self.metadata_only {
            policy.values = Values::Off;
        }
        policy
    }
}

/// A cheap upper estimate of a value's retained JSON size: strings include quotes, containers
/// include punctuation and keys. It is used for queue/open-run accounting and to decide whether
/// ingress has to clip a payload; it never allocates a serialized copy.
fn value_bytes(value: &Value) -> usize {
    match value {
        Value::Null => 4,
        Value::Bool(true) => 4,
        Value::Bool(false) => 5,
        Value::Number(number) => number.to_string().len(),
        Value::String(text) => text.len().saturating_add(2),
        Value::Array(items) => items.iter().fold(2usize, |sum, item| {
            sum.saturating_add(value_bytes(item) + 1)
        }),
        Value::Object(fields) => fields.iter().fold(2usize, |sum, (key, item)| {
            sum.saturating_add(key.len())
                .saturating_add(3)
                .saturating_add(value_bytes(item))
        }),
    }
}

fn error_bytes(error: &ErrorRecord) -> usize {
    96usize
        .saturating_add(error.code.len())
        .saturating_add(error.message.len())
        .saturating_add(error.host_code.as_ref().map_or(0, String::len))
        .saturating_add(error.cover.as_ref().map_or(0, value_bytes))
}

/// Estimated memory of one queued event, including its fixed record overhead.
fn event_bytes(event: &Event) -> usize {
    let base = 96usize;
    match event {
        Event::RunStarted { event, .. } => base
            .saturating_add(event.task_id.as_ref().map_or(0, |id| id.as_str().len()))
            .saturating_add(event.request_id.as_ref().map_or(0, |id| id.as_str().len()))
            .saturating_add(event.code.len())
            .saturating_add(event.host_data.as_ref().map_or(0, value_bytes)),
        Event::RunEnded { event, .. } => base
            .saturating_add(event.result.as_ref().map_or(0, value_bytes))
            .saturating_add(event.replay.as_ref().map_or(0, value_bytes))
            .saturating_add(event.error.as_ref().map_or(0, error_bytes)),
        Event::OperationStarted { event, .. } => base
            .saturating_add(event.name.len())
            .saturating_add(value_bytes(&event.args)),
        Event::OperationNotes { notes, .. } => base.saturating_add(
            notes
                .iter()
                .fold(0usize, |sum, line| sum.saturating_add(line.len() + 24)),
        ),
        Event::OperationEnded { event, .. } => base
            .saturating_add(event.result.as_ref().map_or(0, value_bytes))
            .saturating_add(event.error.as_ref().map_or(0, error_bytes))
            .saturating_add(event.page_after.as_ref().map_or(0, |page| {
                page.url.as_ref().map_or(0, String::len)
                    + page.title.as_ref().map_or(0, String::len)
            })),
    }
}

/// Estimated payload of every command kind; the same value is added at enqueue and subtracted
/// when the writer takes the command out of the channel.
fn command_bytes(command: &Command) -> usize {
    match command {
        Command::Event(event) => event_bytes(event),
        Command::Screenshot { .. } => 128,
        Command::Sweep { .. } => 64,
        Command::Flush(_) => 64,
        Command::Policy(_) => 64,
    }
}

fn broadcast_event_bytes(event: &TraceRecordEvent) -> usize {
    let base = 64usize;
    match event {
        TraceRecordEvent::RunStarted { task, .. } | TraceRecordEvent::RunEnded { task, .. } => {
            base + task.as_ref().map_or(0, |id| id.as_str().len())
        }
        TraceRecordEvent::OperationStarted { task, tab, .. }
        | TraceRecordEvent::OperationEnded { task, tab, .. } => {
            base + task.as_ref().map_or(0, |id| id.as_str().len()) + usize::from(tab.is_some()) * 8
        }
        TraceRecordEvent::RunComplete { .. } => base,
    }
}

fn default_redactor() -> Redactor {
    Redactor::new(RedactionLimits::default())
}

fn raw_value_redactor() -> Redactor {
    Redactor::new(RedactionLimits::new_with_value_bytes(MAX_RAW_VALUE_BYTES))
}

fn clip_text_in_place(text: &mut String) {
    if text.len() > MAX_RAW_TEXT_BYTES {
        *text = default_redactor().text(text);
    }
}

/// Bounds an error record's text and covered-error structure at ingress. The end redactor
/// applies the same limits, so records under the caps are unchanged and oversized raw input
/// cannot sit in the writer queue.
fn bound_error_ingress(error: &mut ErrorRecord, stats: &WriterStats) {
    clip_text_in_place(&mut error.message);
    if let Some(host_code) = error.host_code.as_mut() {
        clip_text_in_place(host_code);
    }
    if let Some(cover) = error.cover.take() {
        if value_bytes(&cover) > MAX_RAW_COVER_BYTES {
            stats.values_dropped.fetch_add(1, Ordering::Relaxed);
        } else {
            error.cover = Some(default_redactor().texts(&cover));
        }
    }
}

/// Clips notes lines at ingress and counts lines past the kept budget, preserving the final
/// `…[+N lines]` marker the end redactor would emit for the original list. No line is retained
/// past `MAX_NOTE_LINES`, so a call with thousands of lines holds at most 64 small strings.
fn bound_notes_ingress(notes: Vec<String>) -> (Vec<String>, u64) {
    let mut kept = Vec::with_capacity(notes.len().min(MAX_NOTE_LINES));
    let mut overflow = 0u64;
    let redactor = default_redactor();
    for line in notes {
        if kept.len() < MAX_NOTE_LINES {
            if line.len() > MAX_NOTE_LINE_BYTES {
                let clipped = redactor
                    .notes(vec![line])
                    .into_iter()
                    .next()
                    .unwrap_or_default();
                kept.push(clipped);
            } else {
                kept.push(line);
            }
        } else {
            overflow = overflow.saturating_add(1);
        }
    }
    (kept, overflow)
}

/// The final notes list: bounded kept lines plus the counted overflow marker, matching what
/// `Redactor::notes` produces for the unbounded list (notes limits do not follow
/// `trace.valueBytes`).
fn finalize_notes(notes: Vec<String>, overflow: u64) -> Vec<String> {
    let redactor = default_redactor();
    let mut lines = notes.into_iter();
    let mut kept: Vec<String> = lines
        .by_ref()
        .take(MAX_NOTE_LINES)
        .map(|line| {
            if line.len() > MAX_NOTE_LINE_BYTES {
                redactor
                    .notes(vec![line])
                    .into_iter()
                    .next()
                    .unwrap_or_default()
            } else {
                line
            }
        })
        .collect();
    let dropped = u64::try_from(lines.count()).unwrap_or(u64::MAX);
    let overflow = overflow.saturating_add(dropped);
    if overflow > 0 {
        kept.push(format!("…[+{overflow} lines]"));
    }
    kept
}

fn open_run_base_bytes(
    task: Option<&TaskId>,
    code: Option<&str>,
    host_data: Option<&Value>,
) -> usize {
    128usize
        .saturating_add(task.map_or(0, |id| id.as_str().len()))
        .saturating_add(code.map_or(0, str::len))
        .saturating_add(host_data.map_or(0, value_bytes))
}

fn open_operation_bytes(args: &Value, notes: &[String], notes_overflow: u64) -> usize {
    64usize
        .saturating_add(value_bytes(args))
        .saturating_add(
            notes
                .iter()
                .fold(0usize, |sum, line| sum.saturating_add(line.len() + 24)),
        )
        .saturating_add(usize::from(notes_overflow > 0))
}

/// A committed change, for live subscribers. Subscribers read details from the store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TraceRecordEvent {
    /// A run was admitted.
    RunStarted {
        /// The run.
        run: RunId,
        /// Its task.
        task: Option<TaskId>,
        /// When.
        at: EpochMillis,
    },
    /// A run ended.
    RunEnded {
        /// The run.
        run: RunId,
        /// Its task.
        task: Option<TaskId>,
        /// How it ended.
        status: RunStatus,
        /// What it changed.
        effects: RunEffects,
        /// When.
        at: EpochMillis,
    },
    /// An operation was admitted.
    OperationStarted {
        /// The operation.
        id: OperationId,
        /// Its run's task.
        task: Option<TaskId>,
        /// The tab it targets.
        tab: Option<TabId>,
        /// The tab it makes its run's and its task's (`trace_store::touched_tab`): `tab`, except
        /// for Neo's own subscriptions (its listeners and event pump), which name every known
        /// tab without acting on one. What a task's follower follows.
        touched: Option<TabId>,
        /// Read or write, so a subscriber can follow a tab's in-flight writes.
        effect: Effect,
        /// When.
        at: EpochMillis,
    },
    /// An operation ended.
    OperationEnded {
        /// The operation.
        id: OperationId,
        /// Its run's task.
        task: Option<TaskId>,
        /// The tab it targeted.
        tab: Option<TabId>,
        /// How it ended.
        outcome: Outcome,
        /// What happened to its side effect.
        delivery: Delivery,
        /// When.
        at: EpochMillis,
    },
    /// A run is complete: it ended and every screenshot job it made was answered, so a re-read
    /// returns the same data. `GET /v1/runs/{id}?wait=` wakes on it. Not an SSE event.
    RunComplete {
        /// The run.
        run: RunId,
    },
}

enum Event {
    RunStarted {
        event: RunStarted,
        /// The raw code was already clipped to the stored code budget at ingress.
        code_cut: bool,
    },
    RunEnded {
        event: RunEnded,
        /// The raw result was already clipped to the largest value budget at ingress.
        result_cut: bool,
    },
    OperationStarted {
        event: OperationStarted,
        /// The raw arguments were already clipped to the largest value budget at ingress.
        args_cut: bool,
    },
    OperationNotes {
        id: OperationId,
        /// At most `MAX_NOTE_LINES` clipped lines from this call.
        notes: Vec<String>,
        /// Lines from this call over the kept lines, counted for the final marker.
        overflow: u64,
    },
    OperationEnded {
        event: OperationEnded,
        /// The raw result was already clipped to the largest value budget at ingress.
        result_cut: bool,
    },
}

enum Command {
    Event(Box<Event>),
    Sweep {
        policy: RetentionPolicy,
        now: EpochMillis,
        reply: oneshot::Sender<Result<Swept, TraceError>>,
    },
    Flush(oneshot::Sender<Result<(), TraceError>>),
    /// The camera's answer to one job. Never dropped: a lost answer would
    /// hold its run incomplete.
    Screenshot {
        op: OperationId,
        shot: Shot,
    },
    /// What to record from now on: the host changed `trace.*`.
    Policy(RecordPolicy),
}

/// Operation events dropped over the backlog cap, per run. Shared by every sink and the writer
/// itself, so a run's count survives the last sink being dropped while its end is still queued.
/// The map keeps at most `MAX_DROPPED_RUNS` runs: a run id that never ends cannot grow it
/// beyond that, and the oldest id is evicted first (its end then records no inherited gap).
#[derive(Default)]
struct DroppedEvents(Mutex<BTreeMap<RunId, u64>>);

impl DroppedEvents {
    fn count(&self, run: RunId) {
        let mut map = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if !map.contains_key(&run) && map.len() >= MAX_DROPPED_RUNS {
            if let Some(oldest) = map.keys().next().copied() {
                map.remove(&oldest);
            }
        }
        let count = map.entry(run).or_default();
        *count = count.saturating_add(1);
    }

    /// Whether any run that has not ended yet lost an operation event.
    fn any(&self) -> bool {
        !self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_empty()
    }

    /// The run's count, taken once.
    fn take(&self, run: RunId) -> u64 {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&run)
            .unwrap_or(0)
    }
}

/// Additive writer gauges, read through [`TraceSink`] accessors.
#[derive(Default)]
struct WriterStats {
    open_runs: AtomicUsize,
    open_run_bytes: AtomicUsize,
    events_dropped: AtomicU64,
    values_dropped: AtomicU64,
    notes_dropped: AtomicU64,
    runs_ttl_abandoned: AtomicU64,
    runs_cap_abandoned: AtomicU64,
    broadcast_suppressed: AtomicU64,
}

/// One command's work inside a batch, its reply already set aside.
enum Work {
    Event(Box<Event>),
    Sweep {
        policy: RetentionPolicy,
        now: EpochMillis,
    },
    Screenshot {
        op: OperationId,
        shot: Shot,
    },
    Policy(RecordPolicy),
}

struct SinkInner {
    tx: mpsc::UnboundedSender<Command>,
    backlog: AtomicUsize,
    backlog_bytes: AtomicUsize,
    config: WriterConfig,
    /// Source-side debug notes cannot wait for the writer queue. Updated before the host
    /// settings call answers, while stored records still follow the ordered policy command.
    record_values: AtomicBool,
    dropped: Arc<DroppedEvents>,
    stats: Arc<WriterStats>,
    shot_stats: Option<Arc<crate::screenshot_queue::ShotQueueStats>>,
    events: broadcast::Sender<TraceRecordEvent>,
}

/// The dispatcher's handle on the writer. Cheap to clone. Dropping the last one lets the writer
/// drain what is queued and stop.
#[derive(Clone)]
pub struct TraceSink {
    inner: Arc<SinkInner>,
}

impl TraceSink {
    /// A run was admitted. Lifecycle events are never dropped; oversized raw code and host data
    /// are bounded at ingress so an open run cannot hoard unbounded input.
    pub fn run_started(&self, mut event: RunStarted) {
        let code_cut = if event.code.len() > MAX_RAW_CODE_BYTES {
            let bounded = default_redactor().code(&event.code);
            event.code = bounded.value;
            bounded.truncation == Truncation::Cut
        } else {
            false
        };
        if let Some(host_data) = event.host_data.as_ref()
            && value_bytes(host_data) > MAX_RAW_HOST_DATA_BYTES
        {
            event.host_data = Some(default_redactor().host_data(host_data).value);
        }
        self.send(Event::RunStarted { event, code_cut });
    }

    /// A run ended. Lifecycle events are never dropped; the raw result is bounded at ingress to
    /// the largest value budget and its truncation flag survives to storage.
    pub fn run_ended(&self, mut event: RunEnded) {
        let mut result_cut = false;
        if let Some(result) = event.result.as_ref()
            && value_bytes(result) > MAX_RAW_VALUE_BYTES
        {
            let bounded = raw_value_redactor().result(result);
            result_cut = bounded.truncation == Truncation::Cut;
            event.result = Some(bounded.value);
        }
        if let Some(error) = event.error.as_mut() {
            bound_error_ingress(error, &self.inner.stats);
        }
        self.send(Event::RunEnded { event, result_cut });
    }

    /// An operation was admitted. Optional arguments are shed under byte pressure, and the whole
    /// event is dropped (and counted as the run's gap) when it still does not fit.
    pub fn op_started(&self, mut event: OperationStarted) {
        if self.over_backlog_count() {
            self.drop_operation_event(event.id.run);
            return;
        }
        let mut args_cut = false;
        if value_bytes(&event.args) > MAX_RAW_VALUE_BYTES {
            let bounded = raw_value_redactor().args(&event.args);
            args_cut = bounded.truncation == Truncation::Cut;
            event.args = bounded.value;
        }
        clip_text_in_place(&mut event.name);
        let run = event.id.run;
        let event = Event::OperationStarted { event, args_cut };
        if let Some(event) = self.admit_operation_event(event, run) {
            self.send(event);
        }
    }

    /// Call-log lines for an open operation, oldest first; each call adds to the lines before
    /// it. The writer holds them with the operation and its [`op_ended`](Self::op_ended) stores
    /// them, so send them first: lines that arrive after the end are dropped, and an
    /// operation's notes never change once it has ended. Lines are clipped and the count beyond
    /// the kept budget is carried to the end marker at ingress, so a huge notes call cannot
    /// grow memory. Dropped too when the writer is far behind, and not counted as a gap: a note
    /// records no effect, so losing one cannot hide a write.
    pub fn op_notes(&self, id: OperationId, notes: Vec<String>) {
        if notes.is_empty() {
            return;
        }
        if self.over_backlog_count() {
            self.inner
                .stats
                .notes_dropped
                .fetch_add(1, Ordering::Relaxed);
            return;
        }
        let (notes, overflow) = bound_notes_ingress(notes);
        let event = Event::OperationNotes {
            id,
            notes,
            overflow,
        };
        if !self.fits_operation_budget(event_bytes(&event)) {
            self.inner
                .stats
                .notes_dropped
                .fetch_add(1, Ordering::Relaxed);
            return;
        }
        self.send(event);
    }

    /// An operation ended. Optional results are shed under byte pressure, and the whole event is
    /// dropped (and counted as the run's gap) when it still does not fit. Raw result/error/page
    /// input is bounded at ingress.
    pub fn op_ended(&self, mut event: OperationEnded) {
        if self.over_backlog_count() {
            self.drop_operation_event(event.id.run);
            return;
        }
        let mut result_cut = false;
        if let Some(result) = event.result.as_ref()
            && value_bytes(result) > MAX_RAW_VALUE_BYTES
        {
            let bounded = raw_value_redactor().result(result);
            result_cut = bounded.truncation == Truncation::Cut;
            event.result = Some(bounded.value);
        }
        if let Some(error) = event.error.as_mut() {
            bound_error_ingress(error, &self.inner.stats);
        }
        if let Some(page) = event.page_after.as_mut() {
            if let Some(url) = page.url.as_mut() {
                clip_text_in_place(url);
            }
            if let Some(title) = page.title.as_mut() {
                clip_text_in_place(title);
            }
        }
        let run = event.id.run;
        let event = Event::OperationEnded { event, result_cut };
        if let Some(event) = self.admit_operation_event(event, run) {
            self.send(event);
        }
    }

    /// The operation's script reached `tabs` besides its target, as a popup's main-world script
    /// reaches its opener through `window.opener`. A takeover lock's settle is to count the
    /// operation as a write in flight on each reached tab. Not recorded yet: the writer stores
    /// reaches from the next commit on.
    pub fn op_reached(&self, event: OperationReached) {
        let _ = event;
    }

    /// Committed changes from now on.
    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<TraceRecordEvent> {
        self.inner.events.subscribe()
    }

    /// Whether an operation event of a run that has not ended was dropped over the backlog cap.
    /// While it is true the store cannot rule out an operation it never heard of, so a reader
    /// that needs "nothing is in flight" (the takeover lock's settle) must not conclude it.
    /// A run's drops clear when its end is recorded; batches lost to a failed commit are
    /// reported by [`TraceSink::flush`] instead.
    #[must_use]
    pub fn lost_operation_events(&self) -> bool {
        self.inner.dropped.any()
    }

    /// Waits until everything sent before this call is committed.
    ///
    /// # Errors
    /// When the writer has stopped, or a batch failed since the previous flush (`BatchLost`):
    /// then some records sent before this call were rolled back.
    pub async fn flush(&self) -> Result<(), TraceError> {
        let (reply, done) = oneshot::channel();
        self.command(Command::Flush(reply))?;
        done.await.map_err(|_| TraceError::Closed)?
    }

    /// Deletes records past `policy`'s age, in order with every other write.
    ///
    /// # Errors
    /// When the writer has stopped or the delete fails.
    pub async fn sweep(
        &self,
        policy: RetentionPolicy,
        now: EpochMillis,
    ) -> Result<Swept, TraceError> {
        let (reply, done) = oneshot::channel();
        self.command(Command::Sweep { policy, now, reply })?;
        done.await.map_err(|_| TraceError::Closed)?
    }

    /// What the writer records from the next event it handles: Neo's own screenshots and the
    /// size of the values it keeps whole (the host's `trace.*` settings). In the queue, so every
    /// record sent before this call follows the old policy and every one after it the new.
    pub fn record_policy(&self, policy: RecordPolicy) {
        let policy = self.inner.config.effective_policy(policy);
        self.inner
            .record_values
            .store(policy.values == Values::On, Ordering::Release);
        if self.command(Command::Policy(policy)).is_err() {
            tracing::warn!("trace writer stopped; record policy not applied");
        }
    }

    /// Whether names and output files must also exclude script content.
    #[must_use]
    pub fn metadata_only(&self) -> bool {
        self.inner.config.metadata_only
    }

    /// The live value choice for source-side logging. Unlike stored records, call-log lines
    /// are printed by the dispatcher, so it must observe a switch before the settings reply.
    #[must_use]
    pub fn values(&self) -> Values {
        if self.inner.record_values.load(Ordering::Acquire) {
            Values::On
        } else {
            Values::Off
        }
    }

    /// A screenshot job's answer, from [`ShotAnswer`]. It goes through the same queue and
    /// backlog count as every command, so the writer's count stays balanced.
    pub(crate) fn screenshot_answered(&self, op: OperationId, shot: Shot) {
        if self.command(Command::Screenshot { op, shot }).is_err() {
            tracing::warn!(%op, "trace writer stopped; screenshot answer lost");
        }
    }

    /// Queued commands not yet taken by the writer (additive metric).
    #[must_use]
    pub fn writer_backlog_events(&self) -> usize {
        self.inner.backlog.load(Ordering::Relaxed)
    }

    /// Estimated queued event bytes not yet taken by the writer (additive metric).
    #[must_use]
    pub fn writer_backlog_bytes(&self) -> usize {
        self.inner.backlog_bytes.load(Ordering::Relaxed)
    }

    /// Open runs held by the writer right now.
    #[must_use]
    pub fn writer_open_runs(&self) -> usize {
        self.inner.stats.open_runs.load(Ordering::Relaxed)
    }

    /// Estimated raw-input bytes of the writer's open runs.
    #[must_use]
    pub fn writer_open_run_bytes(&self) -> usize {
        self.inner.stats.open_run_bytes.load(Ordering::Relaxed)
    }

    /// Operation events dropped over the queue/event bounds (each also counts as its run's gap).
    #[must_use]
    pub fn writer_events_dropped(&self) -> u64 {
        self.inner.stats.events_dropped.load(Ordering::Relaxed)
    }

    /// Optional operation values (arguments, results, notes payloads, oversized covers) shed to
    /// stay within memory bounds.
    #[must_use]
    pub fn writer_values_dropped(&self) -> u64 {
        self.inner.stats.values_dropped.load(Ordering::Relaxed)
    }

    /// Note calls dropped over the queue budget or event cap.
    #[must_use]
    pub fn writer_notes_dropped(&self) -> u64 {
        self.inner.stats.notes_dropped.load(Ordering::Relaxed)
    }

    /// Open runs finalized by the unfinished-run TTL sweep.
    #[must_use]
    pub fn writer_runs_ttl_abandoned(&self) -> u64 {
        self.inner.stats.runs_ttl_abandoned.load(Ordering::Relaxed)
    }

    /// Open runs finalized early to honor `max_open_runs` or `max_open_run_bytes`.
    #[must_use]
    pub fn writer_runs_cap_abandoned(&self) -> u64 {
        self.inner.stats.runs_cap_abandoned.load(Ordering::Relaxed)
    }

    /// Screenshot jobs waiting for the camera; `0` without a camera.
    #[must_use]
    pub fn writer_screenshot_queue_depth(&self) -> usize {
        self.inner
            .shot_stats
            .as_ref()
            .map_or(0, |stats| stats.depth())
    }

    /// Configured screenshot queue capacity; `0` when unbounded or no camera is attached.
    #[must_use]
    pub fn writer_screenshot_queue_capacity(&self) -> usize {
        self.inner
            .shot_stats
            .as_ref()
            .map_or(0, |stats| stats.capacity())
    }

    /// Screenshot jobs refused because the queue was full or closed.
    #[must_use]
    pub fn writer_screenshots_dropped(&self) -> u64 {
        self.inner
            .shot_stats
            .as_ref()
            .map_or(0, |stats| stats.dropped())
    }

    /// Live trace events skipped because their estimated size exceeded `broadcast_bytes`.
    #[must_use]
    pub fn writer_broadcast_suppressed(&self) -> u64 {
        self.inner
            .stats
            .broadcast_suppressed
            .load(Ordering::Relaxed)
    }

    /// Whether this writer runs with `NEO_TRACE_BOUNDS=legacy`.
    #[must_use]
    pub fn legacy_bounds(&self) -> bool {
        self.inner.config.legacy_bounds
    }

    fn over_backlog_count(&self) -> bool {
        self.inner.backlog.load(Ordering::Relaxed) >= self.inner.config.max_backlog
    }

    fn fits_operation_budget(&self, bytes: usize) -> bool {
        let config = &self.inner.config;
        if config.max_event_bytes > 0 && bytes > config.max_event_bytes {
            return false;
        }
        if config.max_backlog_bytes > 0 {
            let used = self.inner.backlog_bytes.load(Ordering::Relaxed);
            if used.saturating_add(bytes) > config.max_backlog_bytes {
                return false;
            }
        }
        true
    }

    fn drop_operation_event(&self, run: RunId) {
        self.inner.dropped.count(run);
        self.inner
            .stats
            .events_dropped
            .fetch_add(1, Ordering::Relaxed);
    }

    /// Admits an operation event within both byte bounds. When the payload does not fit, sheds
    /// its optional value first; if the event still does not fit it is dropped and counted as
    /// the run's gap. Lifecycle events never pass through here.
    fn admit_operation_event(&self, mut event: Event, run: RunId) -> Option<Event> {
        let mut bytes = event_bytes(&event);
        if self.fits_operation_budget(bytes) {
            return Some(event);
        }
        let mut stripped = false;
        match &mut event {
            Event::OperationStarted {
                event: started,
                args_cut,
            } if !started.args.is_null() => {
                started.args = Value::Null;
                *args_cut = false;
                stripped = true;
            }
            Event::OperationEnded {
                event: ended,
                result_cut,
            } if ended.result.is_some() => {
                ended.result = None;
                *result_cut = false;
                stripped = true;
            }
            _ => {}
        }
        if stripped {
            bytes = event_bytes(&event);
            if self.fits_operation_budget(bytes) {
                self.inner
                    .stats
                    .values_dropped
                    .fetch_add(1, Ordering::Relaxed);
                return Some(event);
            }
        }
        self.drop_operation_event(run);
        None
    }

    fn send(&self, event: Event) {
        if self.command(Command::Event(Box::new(event))).is_err() {
            tracing::warn!("trace writer stopped; event lost");
        }
    }

    fn command(&self, command: Command) -> Result<(), TraceError> {
        let bytes = command_bytes(&command);
        self.inner.backlog.fetch_add(1, Ordering::Relaxed);
        self.inner.backlog_bytes.fetch_add(bytes, Ordering::Relaxed);
        self.inner.tx.send(command).map_err(|_| {
            self.inner.backlog.fetch_sub(1, Ordering::Relaxed);
            self.inner.backlog_bytes.fetch_sub(bytes, Ordering::Relaxed);
            TraceError::Closed
        })
    }
}

/// Starts the writer on `store`. It runs until every [`TraceSink`] clone, and every screenshot
/// job's answer, is dropped.
///
/// `screenshots` is the camera's queue (`screenshot_queue`). With `None` there is no camera: no
/// job is made, and a run is complete when it ends.
#[must_use]
pub fn spawn_writer(
    store: &TraceStore,
    redactor: Redactor,
    config: WriterConfig,
    screenshots: Option<ShotQueue>,
) -> TraceSink {
    if config.legacy_bounds {
        tracing::warn!(
            "NEO_TRACE_BOUNDS=legacy: trace writer byte/open-run/screenshot bounds are disabled"
        );
    }
    let (tx, rx) = mpsc::unbounded_channel();
    let dropped = Arc::new(DroppedEvents::default());
    let stats = Arc::new(WriterStats::default());
    let shot_stats = screenshots.as_ref().map(ShotQueue::stats_handle);
    let policy = config.effective_policy(RecordPolicy::default());
    let sink = TraceSink {
        inner: Arc::new(SinkInner {
            tx,
            backlog: AtomicUsize::new(0),
            backlog_bytes: AtomicUsize::new(0),
            config,
            record_values: AtomicBool::new(policy.values == Values::On),
            dropped: Arc::clone(&dropped),
            stats: Arc::clone(&stats),
            shot_stats,
            events: broadcast::channel(config.broadcast_capacity.max(1)).0,
        }),
    };
    let writer = Writer {
        store: store.clone(),
        redactor,
        policy,
        config,
        runs: HashMap::new(),
        open_run_bytes: 0,
        activity_clock: 0,
        stats,
        dropped,
        lost_since_flush: None,
        // A weak handle: the writer must not keep its own channel open.
        sink: Arc::downgrade(&sink.inner),
        shots: screenshots,
        finishing: HashMap::new(),
        planned: Vec::new(),
        answering: HashMap::new(),
        unstored: Vec::new(),
    };
    tokio::spawn(writer.run(rx));
    sink
}

/// What the writer remembers about a run while it is open.
struct OpenRun {
    /// Named by every event the run publishes until its end.
    task: Option<TaskId>,
    /// The code as given, already clipped at ingress to the code budget when oversized.
    /// `None` when the run's start was never seen.
    code: Option<String>,
    /// Whether `code` was clipped at ingress, so storage keeps `code_truncated` set.
    code_cut: bool,
    /// The host's data bounded at ingress to the host-data budget.
    host_data: Option<Value>,
    gaps: u64,
    operations: HashMap<u32, OpenOperation>,
    /// Each tab's last operation and the jobs still out, for the run-end screenshots.
    tabs: TouchedTabs,
    /// Screenshot jobs made for the run and not answered yet.
    pending: u32,
    /// Last event this run took; the TTL sweep compares it against wall time.
    last_activity: TimerInstant,
    /// Writer-local tick of the last event, breaking `last_activity` ties when the host clock
    /// is too coarse to tell two events apart.
    activity_seq: u64,
}

impl OpenRun {
    /// A run the writer has seen no start of: no code and no host data to store.
    fn unseen(task: Option<TaskId>, activity_seq: u64) -> Self {
        Self::new(task, None, false, None, activity_seq)
    }

    fn new(
        task: Option<TaskId>,
        code: Option<String>,
        code_cut: bool,
        host_data: Option<Value>,
        activity_seq: u64,
    ) -> Self {
        Self {
            task,
            code,
            code_cut,
            host_data,
            gaps: 0,
            operations: HashMap::new(),
            tabs: TouchedTabs::default(),
            pending: 0,
            last_activity: TimerInstant::now(),
            activity_seq,
        }
    }

    fn base_bytes(&self) -> usize {
        open_run_base_bytes(
            self.task.as_ref(),
            self.code.as_deref(),
            self.host_data.as_ref(),
        )
    }

    fn total_bytes(&self) -> usize {
        self.base_bytes().saturating_add(
            self.operations
                .values()
                .fold(0usize, |sum, op| sum.saturating_add(op.total_bytes())),
        )
    }

    fn touch(&mut self, activity_seq: u64) {
        self.last_activity = TimerInstant::now();
        self.activity_seq = activity_seq;
    }
}

struct OpenOperation {
    tab: Option<TabId>,
    /// Whether it acted on `tab` (`trace_store::touched_tab`). Neo's own listeners and frame
    /// reads name a tab without acting on it, so even when one fails it takes no picture of it.
    touches: bool,
    /// The operation opens a tab (`trace_store::OPENERS`), whose end names it.
    opens: bool,
    /// Its place in the tree; the host's private typing is never pictured.
    kind: OperationKind,
    effect: Effect,
    /// Raw arguments, bounded at ingress to the largest value budget.
    args: Value,
    /// Whether ingress clipped `args`, so the end's `args_truncated` stays set.
    args_cut: bool,
    /// Clipped note lines; at most `MAX_NOTE_LINES`.
    notes: Vec<String>,
    /// Lines past `MAX_NOTE_LINES`, kept only as the final marker count.
    notes_overflow: u64,
}

impl OpenOperation {
    fn total_bytes(&self) -> usize {
        open_operation_bytes(&self.args, &self.notes, self.notes_overflow)
    }
}

/// Why an open run was finalized before its end command arrived.
#[derive(Clone, Copy)]
enum AbandonReason {
    Ttl,
    Capacity,
}

impl AbandonReason {
    fn as_str(self) -> &'static str {
        match self {
            Self::Ttl => "unfinished_run_ttl",
            Self::Capacity => "open_run_cap",
        }
    }
}

struct Writer {
    store: TraceStore,
    redactor: Redactor,
    policy: RecordPolicy,
    config: WriterConfig,
    runs: HashMap<RunId, OpenRun>,
    /// Sum of `OpenRun::total_bytes` over `runs`, maintained on every mutation.
    open_run_bytes: usize,
    /// Monotonic tick for run activity, so eviction stays deterministic with a coarse clock.
    activity_clock: u64,
    stats: Arc<WriterStats>,
    dropped: Arc<DroppedEvents>,
    /// Why a batch failed since the last flush reply, so that flush reports the loss.
    lost_since_flush: Option<String>,
    sink: std::sync::Weak<SinkInner>,
    /// The camera's queue; `None` without a camera.
    shots: Option<ShotQueue>,
    /// Runs that ended with screenshot jobs unanswered, and how many. A run leaves once the
    /// batch storing its last answer commits.
    finishing: HashMap<RunId, u32>,
    /// The current batch's jobs. They reach the camera once the batch commits; a batch that
    /// rolls back drops them, and each answers `Dropped`.
    planned: Vec<ShotJob>,
    /// The current batch's answers, per run. They come off `finishing` and `pending` once the
    /// batch commits, never before: a batch that rolls back hands its answers to the next one,
    /// which counts them again.
    answering: HashMap<RunId, u32>,
    /// Answers that a rolled-back batch did not store, oldest first. The next batch stores them
    /// ahead of its own commands.
    unstored: Vec<(OperationId, Shot)>,
}

impl Writer {
    async fn run(mut self, mut rx: mpsc::UnboundedReceiver<Command>) {
        let ttl = self.config.unfinished_run_ttl;
        let mut sweep = if ttl.is_zero() {
            None
        } else {
            let period = ttl.min(Duration::from_secs(30));
            // The first tick is one period away: an immediate tick would register a deadline of
            // "now" at writer start, which never fires when Tokio's paused manual clock has
            // auto-advance held off by a blocking task (the run-service tests' harness).
            let mut interval = tokio::time::interval_at(TimerInstant::now() + period, period);
            interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
            Some(interval)
        };
        loop {
            let first = match sweep.as_mut() {
                Some(interval) => tokio::select! {
                    command = rx.recv() => match command {
                        Some(command) => command,
                        None => break,
                    },
                    _ = interval.tick() => {
                        self.sweep_unfinished_runs().await;
                        continue;
                    }
                },
                None => match rx.recv().await {
                    Some(command) => command,
                    None => break,
                },
            };
            let mut bytes = command_bytes(&first);
            let mut batch = vec![first];
            let deadline = tokio::time::Instant::now() + self.config.batch_window;
            while batch.len() < self.config.batch_max {
                match tokio::time::timeout_at(deadline, rx.recv()).await {
                    Ok(Some(command)) => {
                        bytes = bytes.saturating_add(command_bytes(&command));
                        batch.push(command);
                    }
                    Ok(None) | Err(_) => break,
                }
            }
            let count = batch.len();
            self.commit(batch).await;
            if let Some(sink) = self.sink.upgrade() {
                sink.backlog.fetch_sub(count, Ordering::Relaxed);
                sink.backlog_bytes.fetch_sub(bytes, Ordering::Relaxed);
            }
        }
    }

    fn next_activity(&mut self) -> u64 {
        self.activity_clock = self.activity_clock.wrapping_add(1);
        self.activity_clock
    }

    fn sync_open_stats(&self) {
        self.stats
            .open_runs
            .store(self.runs.len(), Ordering::Relaxed);
        self.stats
            .open_run_bytes
            .store(self.open_run_bytes, Ordering::Relaxed);
    }

    fn publish_events(&self, published: Vec<TraceRecordEvent>) {
        let Some(sink) = self.sink.upgrade() else {
            return;
        };
        let cap = self.config.broadcast_bytes;
        for change in published {
            if cap > 0 && broadcast_event_bytes(&change) > cap {
                self.stats
                    .broadcast_suppressed
                    .fetch_add(1, Ordering::Relaxed);
                continue;
            }
            // No subscriber is not an error.
            let _ = sink.events.send(change);
        }
    }

    async fn commit(&mut self, batch: Vec<Command>) {
        // Every reply is taken out of the batch before the transaction runs. A command that
        // fails part-way through must not drop the replies of the commands after it: their
        // callers would see `Closed` instead of the batch's real outcome. Answers are set aside
        // the same way, so a rollback hands all of them on. The ones an earlier rollback handed
        // on go first: they were queued before this batch.
        let mut answers = mem::take(&mut self.unstored);
        let mut work = Vec::with_capacity(answers.len() + batch.len());
        work.extend(
            answers
                .iter()
                .map(|&(op, shot)| Work::Screenshot { op, shot }),
        );
        let mut sweep_replies = Vec::new();
        let mut flushes = Vec::new();
        // The batch's last policy, for a batch that rolls back before it reaches it: the host's
        // change was saved and answered, and an unchanged repeat would not send it again.
        let mut last_policy = None;
        for command in batch {
            match command {
                Command::Event(event) => work.push(Work::Event(event)),
                Command::Sweep { policy, now, reply } => {
                    work.push(Work::Sweep { policy, now });
                    sweep_replies.push(reply);
                }
                Command::Flush(reply) => flushes.push(reply),
                Command::Screenshot { op, shot } => {
                    work.push(Work::Screenshot { op, shot });
                    answers.push((op, shot));
                }
                Command::Policy(policy) => {
                    last_policy = Some(policy);
                    work.push(Work::Policy(policy));
                }
            }
        }
        let mut published = Vec::new();
        let mut swept = Vec::new();
        let result = async {
            let tx = TraceBatch::begin(self.store.db()).await?;
            for item in work {
                match item {
                    Work::Event(event) => self.apply(&tx, *event, &mut published).await?,
                    Work::Sweep { policy, now } => {
                        let files = self.store.files().clone();
                        let outputs = self.store.outputs().clone();
                        swept.push(tx.sweep(&files, &outputs, policy, now).await?);
                    }
                    Work::Policy(policy) => self.set_policy(policy),
                    Work::Screenshot { op, shot } => {
                        tx.store_screenshot(op, shot).await?;
                        // Only run-end shots read this, so it need not wait for the commit: an
                        // answer that a rollback hands on is taken off again, which is a no-op.
                        if let Some(run) = self.runs.get_mut(&op.run) {
                            run.tabs.answered(op.seq);
                        }
                        if self.answered(op.run) && tx.complete_run(op.run).await? {
                            published.push(TraceRecordEvent::RunComplete { run: op.run });
                        }
                    }
                }
            }
            tx.commit().await?;
            Ok::<(), TraceError>(())
        }
        .await;
        // Jobs leave only once their operations' rows are on disk. A rolled-back batch drops
        // its jobs, and each dropped answer reports `Dropped` through the queue, so its run
        // still completes.
        let planned = mem::take(&mut self.planned);
        let answering = mem::take(&mut self.answering);
        match result {
            Ok(()) => {
                self.settle(answering);
                if let Some(shots) = &self.shots {
                    for job in planned {
                        shots.send(job);
                    }
                }
                // After the commit, so the deletes are in the log the checkpoint empties, and
                // before the reply, so a sweep that answered has left nothing it deleted behind.
                if swept.iter().any(|swept| swept.runs > 0) {
                    self.store.truncate_log().await;
                }
                for (swept, reply) in swept.into_iter().zip(sweep_replies) {
                    let _ = reply.send(Ok(swept));
                }
                self.publish_events(published);
            }
            Err(error) => {
                tracing::error!(%error, "trace batch failed; its records are lost");
                // Its records are gone, but what the host asked to record from now on holds.
                if let Some(policy) = last_policy {
                    self.set_policy(policy);
                }
                drop(planned);
                for reply in sweep_replies {
                    let _ = reply.send(Err(TraceError::BatchLost(error.to_string())));
                }
                for run in self.runs.values_mut() {
                    run.gaps += 1;
                }
                self.unstored = answers;
                self.lost_since_flush = Some(error.to_string());
            }
        }
        self.sync_open_stats();
        if !flushes.is_empty() {
            let lost = self.lost_since_flush.take();
            for flush in flushes {
                let _ = flush.send(match &lost {
                    Some(reason) => Err(TraceError::BatchLost(reason.clone())),
                    None => Ok(()),
                });
            }
        }
    }

    async fn apply(
        &mut self,
        tx: &TraceBatch,
        event: Event,
        published: &mut Vec<TraceRecordEvent>,
    ) -> Result<(), TraceError> {
        let change = match event {
            Event::RunStarted { event, code_cut } => {
                let base = open_run_base_bytes(
                    event.task_id.as_ref(),
                    Some(&event.code),
                    event.host_data.as_ref(),
                );
                self.make_room_for_new_run(tx, event.id, base, published)
                    .await?;
                tx.insert_run(RunStartRow {
                    id: event.id,
                    task: event.task_id.as_ref(),
                    at: event.at,
                    request_id: event.request_id.as_ref(),
                    tabs_scope: Some(event.tabs_scope),
                    access: event.access,
                })
                .await?;
                if let Some(old) = self.runs.remove(&event.id) {
                    self.open_run_bytes = self.open_run_bytes.saturating_sub(old.total_bytes());
                }
                let activity_seq = self.next_activity();
                let run = OpenRun::new(
                    event.task_id.clone(),
                    Some(event.code),
                    code_cut,
                    event.host_data,
                    activity_seq,
                );
                self.open_run_bytes = self.open_run_bytes.saturating_add(run.total_bytes());
                self.runs.insert(event.id, run);
                Some(TraceRecordEvent::RunStarted {
                    run: event.id,
                    task: event.task_id,
                    at: event.at,
                })
            }
            Event::OperationStarted { event, args_cut } => {
                self.operation_started(tx, event, args_cut, published)
                    .await?
            }
            Event::OperationNotes {
                id,
                notes,
                overflow,
            } => {
                let incoming = u64::try_from(notes.len()).unwrap_or(u64::MAX);
                let mut delta = 0isize;
                let activity_seq = self.next_activity();
                if let Some(run) = self.runs.get_mut(&id.run) {
                    run.touch(activity_seq);
                    if let Some(open) = run.operations.get_mut(&id.seq) {
                        let before = open.total_bytes();
                        let room = MAX_NOTE_LINES.saturating_sub(open.notes.len());
                        let keep = room.min(notes.len());
                        open.notes.extend(notes.into_iter().take(keep));
                        let extra =
                            incoming.saturating_sub(u64::try_from(keep).unwrap_or(u64::MAX));
                        open.notes_overflow = open
                            .notes_overflow
                            .saturating_add(overflow)
                            .saturating_add(extra);
                        let after = open.total_bytes();
                        delta = isize::try_from(after)
                            .unwrap_or(isize::MAX)
                            .saturating_sub(isize::try_from(before).unwrap_or(isize::MAX));
                    }
                }
                if delta >= 0 {
                    self.open_run_bytes = self
                        .open_run_bytes
                        .saturating_add(usize::try_from(delta).unwrap_or(usize::MAX));
                } else {
                    self.open_run_bytes = self
                        .open_run_bytes
                        .saturating_sub(usize::try_from(-delta).unwrap_or(usize::MAX));
                }
                None
            }
            Event::OperationEnded { event, result_cut } => {
                self.operation_ended(tx, event, result_cut).await?
            }
            Event::RunEnded { event, result_cut } => {
                return self.run_ended(tx, event, result_cut, published).await;
            }
        };
        published.extend(change);
        Ok(())
    }

    async fn operation_started(
        &mut self,
        tx: &TraceBatch,
        mut event: OperationStarted,
        mut args_cut: bool,
        published: &mut Vec<TraceRecordEvent>,
    ) -> Result<Option<TraceRecordEvent>, TraceError> {
        if !self.runs.contains_key(&event.id.run) {
            // Its run's start was never seen (a failed batch): keep the operation reachable.
            let base = open_run_base_bytes(None, None, None);
            self.make_room_for_new_run(tx, event.id.run, base, published)
                .await?;
            tx.insert_run(RunStartRow {
                id: event.id.run,
                task: None,
                at: event.at,
                request_id: None,
                tabs_scope: None,
                access: None,
            })
            .await?;
            let activity_seq = self.next_activity();
            let run = OpenRun::unseen(None, activity_seq);
            self.open_run_bytes = self.open_run_bytes.saturating_add(run.total_bytes());
            self.runs.insert(event.id.run, run);
        }
        // Keep open-run raw input inside `max_open_run_bytes`: older runs leave first, and when
        // no other run can make room the incoming arguments and then other open arguments are
        // shed (each counted), so the map's payload cannot grow without bound.
        let mut op_bytes = open_operation_bytes(&event.args, &[], 0);
        let byte_cap = self.config.max_open_run_bytes;
        if byte_cap > 0 && self.open_run_bytes.saturating_add(op_bytes) > byte_cap {
            while self.open_run_bytes.saturating_add(op_bytes) > byte_cap {
                if !self
                    .abandon_oldest(tx, Some(event.id.run), AbandonReason::Capacity, published)
                    .await?
                {
                    break;
                }
            }
            if self.open_run_bytes.saturating_add(op_bytes) > byte_cap && !event.args.is_null() {
                event.args = Value::Null;
                args_cut = false;
                self.stats.values_dropped.fetch_add(1, Ordering::Relaxed);
                op_bytes = open_operation_bytes(&event.args, &[], 0);
            }
            if self.open_run_bytes.saturating_add(op_bytes) > byte_cap {
                let mut freed = 0usize;
                if let Some(run) = self.runs.get_mut(&event.id.run) {
                    for open in run.operations.values_mut() {
                        if !open.args.is_null() {
                            let before = open.total_bytes();
                            open.args = Value::Null;
                            open.args_cut = false;
                            let after = open.total_bytes();
                            freed = freed.saturating_add(before.saturating_sub(after));
                            self.stats.values_dropped.fetch_add(1, Ordering::Relaxed);
                            if self
                                .open_run_bytes
                                .saturating_sub(freed)
                                .saturating_add(op_bytes)
                                <= byte_cap
                            {
                                break;
                            }
                        }
                    }
                }
                if freed > 0 {
                    self.open_run_bytes = self.open_run_bytes.saturating_sub(freed);
                }
            }
        }
        // Names identify running operations immediately; input still waits for the end.
        let name = self.redactor.text(&event.name);
        let touched = trace_store::touched_tab(&event.name, event.site.is_some(), event.tab);
        tx.insert_operation(OperationStartRow {
            site: event.site,
            id: event.id,
            parent: event.parent,
            name: &name,
            kind: event.kind,
            effect: event.effect,
            tab: event.tab,
            at: event.at,
        })
        .await?;
        let open = OpenOperation {
            tab: event.tab,
            touches: touched.is_some(),
            opens: trace_store::OPENERS.contains(&event.name.as_str()),
            kind: event.kind,
            effect: event.effect,
            args: event.args,
            args_cut,
            notes: Vec::new(),
            notes_overflow: 0,
        };
        let op_bytes = open.total_bytes();
        let mut task = None;
        let activity_seq = self.next_activity();
        if let Some(run) = self.runs.get_mut(&event.id.run) {
            run.touch(activity_seq);
            // The run-end shots go to the run's tabs as its record names them (`link_tab`): Neo's
            // own subscriptions (`trace_store::SUBSCRIPTIONS`, its listeners and event pump) and
            // frame reads (`trace_store::NEO_READS`) name a
            // tab without acting on it, so they make no tab the run's, nor a tab's last operation.
            if let Some(tab) = touched {
                run.tabs.admitted(tab, event.id.seq);
                if !screenshot_rule::pictured(event.kind) {
                    run.tabs.withhold(tab);
                }
            }
            task = run.task.clone();
            run.operations.insert(event.id.seq, open);
            self.open_run_bytes = self.open_run_bytes.saturating_add(op_bytes);
        }
        Ok(Some(TraceRecordEvent::OperationStarted {
            id: event.id,
            task,
            tab: event.tab,
            touched,
            effect: event.effect,
            at: event.at,
        }))
    }

    async fn operation_ended(
        &mut self,
        tx: &TraceBatch,
        event: OperationEnded,
        result_cut: bool,
    ) -> Result<Option<TraceRecordEvent>, TraceError> {
        let mut removed_bytes = 0usize;
        let activity_seq = self.next_activity();
        let mut open = match self.runs.get_mut(&event.id.run) {
            Some(run) => {
                run.touch(activity_seq);
                match run.operations.remove(&event.id.seq) {
                    Some(open) => {
                        removed_bytes = open.total_bytes();
                        Some(open)
                    }
                    None => None,
                }
            }
            None => None,
        };
        if removed_bytes > 0 {
            self.open_run_bytes = self.open_run_bytes.saturating_sub(removed_bytes);
        }
        let redactor = self.redactor.clone();
        let keep = self.policy.values == Values::On;
        let args_cut = open.as_ref().is_some_and(|open| open.args_cut);
        let precise = open
            .as_ref()
            .filter(|_| keep)
            .map(|open| redactor.args(&open.args));
        let notes = open
            .as_mut()
            .filter(|_| keep)
            .map(|open| {
                let overflow = open.notes_overflow;
                finalize_notes(mem::take(&mut open.notes), overflow)
            })
            .unwrap_or_default();
        let result = event
            .result
            .as_ref()
            .filter(|_| keep)
            .map(|result| redactor.result(result));
        let error = event.error.map(|mut error| {
            error.message = if keep {
                redactor.text(&error.message)
            } else {
                String::new()
            };
            // A covered error's cover holds page text (its name, its controls' names): stored
            // only with values on, and clipped as the message is.
            error.cover = error
                .cover
                .take()
                .filter(|_| keep)
                .map(|cover| redactor.texts(&cover));
            error
        });
        let page = event.page_after.map(|mut page| {
            // A later page can echo input in either field. Openers still need the tab ID.
            if self.config.metadata_only {
                page.url = None;
                page.title = None;
            } else {
                page.url = page.url.map(|url| redactor.text(&url));
                page.title = page.title.map(|title| redactor.text(&title));
            }
            page
        });
        let matched = tx
            .end_operation(OperationEndRow {
                values: self.policy.values.marker(),
                id: event.id,
                at: event.at,
                outcome: event.outcome,
                delivery: event.delivery,
                sent_at: event.sent_at,
                args: precise
                    .as_ref()
                    .map(|args| (&args.value, args_cut || args.truncation == Truncation::Cut)),
                result: result.as_ref().map(|result| {
                    (
                        &result.value,
                        result_cut || result.truncation == Truncation::Cut,
                    )
                }),
                error: error.as_ref(),
                notes: &notes,
                page: page.as_ref(),
                main_world: event.main_world,
                frames_incomplete: event.frames_incomplete,
            })
            .await?;
        if !matched {
            if let Some(run) = self.runs.get_mut(&event.id.run) {
                run.gaps += 1;
            }
            return Ok(None);
        }
        // The tab an opener opened is the run's: it had no target to link at the start. It is a
        // tab the run touched for the run-end shots too, as for the run's tabs.
        if let (true, Some(tab)) = (
            open.as_ref().is_some_and(|open| open.opens),
            page.as_ref().and_then(|page| page.tab_id),
        ) {
            tx.link_tab(event.id.run, tab).await?;
            if let Some(run) = self.runs.get_mut(&event.id.run) {
                run.tabs.admitted(tab, event.id.seq);
            }
        }
        let shot_tab = open.as_ref().filter(|open| open.touches).and_then(|open| {
            screenshot_rule::after_op(
                open.kind,
                open.effect,
                open.tab,
                event.outcome,
                error.as_ref(),
            )
        });
        // Only while its run is open: a job for an ended run would hold it incomplete again. An
        // operation that starts after its run ended reopens the run here, so `finishing` is
        // checked too.
        if let Some(tab) = shot_tab
            && self.runs.contains_key(&event.id.run)
            && !self.finishing.contains_key(&event.id.run)
            && self.plan_shot(event.id, tab)
            && let Some(run) = self.runs.get_mut(&event.id.run)
        {
            run.pending += 1;
            run.tabs.shot(tab, event.id.seq);
        }
        Ok(Some(TraceRecordEvent::OperationEnded {
            id: event.id,
            task: self
                .runs
                .get(&event.id.run)
                .and_then(|run| run.task.clone()),
            tab: open.and_then(|open| open.tab),
            outcome: event.outcome,
            delivery: event.delivery,
            at: event.at,
        }))
    }

    async fn run_ended(
        &mut self,
        tx: &TraceBatch,
        event: RunEnded,
        result_cut: bool,
        published: &mut Vec<TraceRecordEvent>,
    ) -> Result<(), TraceError> {
        let open = self.runs.remove(&event.id);
        if let Some(run) = &open {
            self.open_run_bytes = self.open_run_bytes.saturating_sub(run.total_bytes());
        }
        let gaps = self.dropped.take(event.id) + open.as_ref().map_or(0, |run| run.gaps);
        let mut pending = open.as_ref().map_or(0, |run| run.pending);
        for (tab, seq) in open
            .as_ref()
            .map(|run| run.tabs.run_end())
            .unwrap_or_default()
        {
            if self.plan_shot(OperationId::new(event.id, seq), tab) {
                pending += 1;
            }
        }
        // Answers earlier in this batch count toward the end, though they come off the run's
        // count only when the batch commits.
        let complete = pending <= self.answering.get(&event.id).copied().unwrap_or(0);
        let redactor = self.redactor.clone();
        // The end command decides persistence. Raw input stayed in memory until this point,
        // so a policy changed during a run also covers its code, host data and stored reply.
        let keep = self.policy.values == Values::On;
        let result = event
            .result
            .as_ref()
            .filter(|_| keep)
            .map(|result| redactor.result(result));
        let result_truncated = result_cut
            || result
                .as_ref()
                .is_some_and(|result| result.truncation == Truncation::Cut);
        let error = event.error.map(|mut error| {
            error.message = if keep {
                redactor.text(&error.message)
            } else {
                String::new()
            };
            // A covered error's cover holds page text (its name, its controls' names): stored
            // only with values on, and clipped as the message is.
            error.cover = error
                .cover
                .take()
                .filter(|_| keep)
                .map(|cover| redactor.texts(&cover));
            error
        });
        let bounded: Option<(String, bool)> = match open.as_ref().filter(|_| keep) {
            Some(run) => run.code.as_deref().map(|code| {
                if run.code_cut {
                    (code.to_string(), true)
                } else {
                    let bounded = redactor.code(code);
                    (bounded.value, bounded.truncation == Truncation::Cut)
                }
            }),
            _ => None,
        };
        let host_data = open.as_ref().filter(|_| keep).and_then(|run| {
            let data = run.host_data.as_ref()?;
            Some(redactor.host_data(data).value)
        });
        let code = match bounded.as_ref() {
            Some((text, truncated)) => RunCode::Stored {
                text,
                truncated: *truncated,
            },
            _ if !keep => RunCode::NotRecorded,
            _ => RunCode::Unavailable,
        };
        let replay_window =
            i64::try_from(self.config.replay_window.as_millis()).unwrap_or(i64::MAX);
        let effects = tx
            .end_run(RunEndRow {
                values: self.policy.values.marker(),
                id: event.id,
                at: event.at,
                status: event.status,
                error: error.as_ref(),
                result: result.as_ref().map(|result| &result.value),
                result_truncated,
                code,
                host_data: host_data.as_ref(),
                replay: event.replay.as_ref().filter(|_| keep),
                replay_until: event
                    .replay
                    .as_ref()
                    .filter(|_| keep)
                    .map(|_| event.at.plus_millis(replay_window)),
                gaps,
                complete,
            })
            .await?;
        if pending > 0 {
            self.finishing.insert(event.id, pending);
        }
        // A run the writer never saw start still names its stored task; a run with no row at
        // all publishes nothing.
        let task = match open {
            Some(run) => Some(run.task),
            None => tx.run_task(event.id).await?,
        };
        if let Some(task) = task {
            published.push(TraceRecordEvent::RunEnded {
                run: event.id,
                task,
                status: event.status,
                effects,
                at: event.at,
            });
            if complete {
                published.push(TraceRecordEvent::RunComplete { run: event.id });
            }
        }
        Ok(())
    }

    /// Evicts open runs for capacity: excludes `keep` (the run currently being admitted or
    /// updated) and finalizes the least-recently-active victim with a terminal row before the
    /// caller inserts or grows a run.
    async fn abandon_oldest(
        &mut self,
        tx: &TraceBatch,
        keep: Option<RunId>,
        reason: AbandonReason,
        published: &mut Vec<TraceRecordEvent>,
    ) -> Result<bool, TraceError> {
        let victim = self
            .runs
            .iter()
            .filter(|(id, _)| Some(**id) != keep)
            .min_by_key(|(_, run)| (run.last_activity, run.activity_seq))
            .map(|(id, _)| *id);
        let Some(victim) = victim else {
            return Ok(false);
        };
        self.abandon_run(tx, victim, EpochMillis::now(), reason, published)
            .await?;
        Ok(true)
    }

    async fn make_room_for_new_run(
        &mut self,
        tx: &TraceBatch,
        new_id: RunId,
        base_bytes: usize,
        published: &mut Vec<TraceRecordEvent>,
    ) -> Result<(), TraceError> {
        if self.runs.contains_key(&new_id) {
            return Ok(());
        }
        if self.config.max_open_runs > 0 {
            while self.runs.len() >= self.config.max_open_runs {
                if !self
                    .abandon_oldest(tx, Some(new_id), AbandonReason::Capacity, published)
                    .await?
                {
                    break;
                }
            }
        }
        if self.config.max_open_run_bytes > 0 {
            while self.open_run_bytes.saturating_add(base_bytes) > self.config.max_open_run_bytes {
                if !self
                    .abandon_oldest(tx, Some(new_id), AbandonReason::Capacity, published)
                    .await?
                {
                    break;
                }
            }
        }
        Ok(())
    }

    /// Finalizes one open run that will never receive its own end command: the TTL sweep's
    /// abandoned run or a capacity eviction. The stored row gets `RunStatus::Timeout`, a
    /// `run_abandoned` Neo error, its gaps (including inherited dropped events) and the same
    /// code/host-data policy as a real end; no run-end screenshots are planned for an idle run,
    /// while jobs already out still settle through `finishing`.
    async fn abandon_run(
        &mut self,
        tx: &TraceBatch,
        id: RunId,
        at: EpochMillis,
        reason: AbandonReason,
        published: &mut Vec<TraceRecordEvent>,
    ) -> Result<(), TraceError> {
        let open = self.runs.remove(&id);
        if let Some(run) = &open {
            self.open_run_bytes = self.open_run_bytes.saturating_sub(run.total_bytes());
        }
        let gaps = self.dropped.take(id) + open.as_ref().map_or(0, |run| run.gaps);
        let redactor = self.redactor.clone();
        let keep = self.policy.values == Values::On;
        let bounded: Option<(String, bool)> = match open.as_ref().filter(|_| keep) {
            Some(run) => run.code.as_deref().map(|code| {
                if run.code_cut {
                    (code.to_string(), true)
                } else {
                    let bounded = redactor.code(code);
                    (bounded.value, bounded.truncation == Truncation::Cut)
                }
            }),
            _ => None,
        };
        let host_data = open.as_ref().filter(|_| keep).and_then(|run| {
            let data = run.host_data.as_ref()?;
            Some(redactor.host_data(data).value)
        });
        let code = match bounded.as_ref() {
            Some((text, truncated)) => RunCode::Stored {
                text,
                truncated: *truncated,
            },
            _ if !keep => RunCode::NotRecorded,
            _ => RunCode::Unavailable,
        };
        let error = ErrorRecord {
            owner: ErrorOwner::Neo,
            code: "run_abandoned".to_string(),
            diagnostic_code: None,
            message: format!(
                "trace writer abandoned an unfinished run ({})",
                reason.as_str()
            ),
            host_code: None,
            retryable: false,
            operation_id: None,
            cover: None,
        };
        let pending = open.as_ref().map_or(0, |run| run.pending);
        let complete = pending <= self.answering.get(&id).copied().unwrap_or(0);
        let effects = tx
            .end_run(RunEndRow {
                values: self.policy.values.marker(),
                id,
                at,
                status: RunStatus::Timeout,
                error: Some(&error),
                result: None,
                result_truncated: false,
                code,
                host_data: host_data.as_ref(),
                replay: None,
                replay_until: None,
                gaps,
                complete,
            })
            .await?;
        if pending > 0 {
            self.finishing.insert(id, pending);
        }
        match reason {
            AbandonReason::Ttl => {
                self.stats
                    .runs_ttl_abandoned
                    .fetch_add(1, Ordering::Relaxed);
            }
            AbandonReason::Capacity => {
                self.stats
                    .runs_cap_abandoned
                    .fetch_add(1, Ordering::Relaxed);
            }
        }
        let task = open.map(|run| run.task);
        if let Some(task) = task {
            published.push(TraceRecordEvent::RunEnded {
                run: id,
                task,
                status: RunStatus::Timeout,
                effects,
                at,
            });
            if complete {
                published.push(TraceRecordEvent::RunComplete { run: id });
            }
        }
        Ok(())
    }

    /// Finalizes open runs idle past `unfinished_run_ttl` in one transaction and publishes
    /// their terminal events, so a lost dispatcher cannot leave open runs (and their raw input)
    /// growing for the life of the process or hide a run from request-id replay without a row.
    async fn sweep_unfinished_runs(&mut self) {
        let ttl = self.config.unfinished_run_ttl;
        if ttl.is_zero() {
            return;
        }
        let now = TimerInstant::now();
        let expired: Vec<RunId> = self
            .runs
            .iter()
            .filter(|(_, run)| now.duration_since(run.last_activity) >= ttl)
            .map(|(id, _)| *id)
            .collect();
        if expired.is_empty() {
            return;
        }
        let at = EpochMillis::now();
        let mut published = Vec::new();
        let result = async {
            let tx = TraceBatch::begin(self.store.db()).await?;
            for id in expired {
                if self.runs.contains_key(&id) {
                    self.abandon_run(&tx, id, at, AbandonReason::Ttl, &mut published)
                        .await?;
                }
            }
            tx.commit().await?;
            Ok::<(), TraceError>(())
        }
        .await;
        self.sync_open_stats();
        match result {
            Ok(()) => {
                self.publish_events(published);
            }
            Err(error) => {
                tracing::error!(%error, "trace unfinished-run sweep failed");
                for run in self.runs.values_mut() {
                    run.gaps += 1;
                }
            }
        }
    }

    /// Makes a job for `op` on `tab`, which reaches the camera once this batch commits. False
    /// without a camera, while the host turned Neo's screenshots off, or once no sink is left to
    /// carry the answer back (the writer is draining after its last sink was dropped).
    fn plan_shot(&mut self, op: OperationId, tab: TabId) -> bool {
        if self.policy.screenshots == Screenshots::Off {
            return false;
        }
        let (Some(_), Some(inner)) = (&self.shots, self.sink.upgrade()) else {
            return false;
        };
        self.planned.push(ShotJob {
            op,
            tab,
            path: self.store.files().path(op),
            answer: ShotAnswer::new(op, TraceSink { inner }),
        });
        true
    }

    /// The host's policy, from now on. The redactor is rebuilt from it, so a raised
    /// `value_bytes` keeps the next operation's values whole. A policy is not a row: a batch that
    /// rolls back keeps it.
    fn set_policy(&mut self, policy: RecordPolicy) {
        if policy != self.policy {
            self.redactor = Redactor::new(policy.limits());
            self.policy = policy;
        }
    }

    /// Counts one answered job of `run` in this batch. True when it answers the last job of a
    /// run that has ended, which this batch then completes. An ended run's jobs are counted in
    /// `finishing` even when a late operation has reopened the run in `runs`.
    fn answered(&mut self, run: RunId) -> bool {
        let answered = self.answering.entry(run).or_default();
        *answered += 1;
        self.finishing
            .get(&run)
            .is_some_and(|pending| *pending <= *answered)
    }

    /// Takes a committed batch's answers off its runs' counts. A run left with no job out
    /// leaves `finishing`.
    fn settle(&mut self, answering: HashMap<RunId, u32>) {
        for (run, answered) in answering {
            if let Some(pending) = self.finishing.get_mut(&run) {
                *pending = pending.saturating_sub(answered);
                if *pending == 0 {
                    self.finishing.remove(&run);
                }
            } else if let Some(open) = self.runs.get_mut(&run) {
                open.pending = open.pending.saturating_sub(answered);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        TraceRecordEvent, TraceSink, WriterConfig, finalize_notes, parse_bytes, parse_count,
        spawn_writer,
    };
    use crate::{
        Delivery, Effect, EpochMillis, OperationEnded, OperationId, OperationKind,
        OperationStarted, Outcome, RecordPolicy, RedactionLimits, Redactor, RetentionPolicy,
        RunEnded, RunId, RunStarted, RunStatus, RunTabsScope, Shot, ShotRead, TraceError,
        TraceStore, screenshot_queue,
    };
    use browseros_core::TabId;
    use std::time::Duration;

    async fn writer() -> (tempfile::TempDir, TraceStore, TraceSink) {
        let dir = tempfile::tempdir().unwrap_or_else(|error| panic!("tempdir: {error}"));
        let store = TraceStore::open(&dir.path().join("trace.db"))
            .await
            .unwrap_or_else(|error| panic!("open: {error}"));
        let sink = spawn_writer(
            &store,
            Redactor::new(RedactionLimits::default()),
            WriterConfig::default(),
            None,
        );
        (dir, store, sink)
    }

    /// The host's policy reaches the writer in its queue, beside records. A batch that rolls back
    /// before it reaches the policy loses its records, never the policy: the change was saved and
    /// answered, so nothing would send it again.
    #[tokio::test]
    async fn a_policy_in_a_batch_that_rolls_back_still_applies()
    -> Result<(), Box<dyn std::error::Error>> {
        let (_dir, store, sink) = writer().await;
        crate::storage::test_faults::reject_test_operation(store.db(), true).await?;
        // On this test's one thread the writer reads both before it runs: one batch.
        sink.op_started(OperationStarted {
            site: None,
            id: OperationId::new(RunId::new(), 1),
            parent: None,
            name: "test.fail".into(),
            kind: OperationKind::Builtin,
            effect: Effect::Read,
            tab: None,
            args: serde_json::Value::Null,
            at: EpochMillis::from_millis(1),
        });
        sink.record_policy(RecordPolicy {
            value_bytes: 262_144,
            ..RecordPolicy::default()
        });
        let lost = sink.flush().await;
        assert!(matches!(lost, Err(TraceError::BatchLost(_))), "{lost:?}");
        crate::storage::test_faults::reject_test_operation(store.db(), false).await?;

        let run = RunId::new();
        let id = OperationId::new(run, 1);
        sink.op_started(OperationStarted {
            site: None,
            id,
            parent: None,
            name: "page.evaluate".into(),
            kind: OperationKind::Builtin,
            effect: Effect::Read,
            tab: None,
            args: serde_json::Value::Null,
            at: EpochMillis::from_millis(2),
        });
        sink.op_ended(OperationEnded {
            id,
            outcome: Outcome::Ok,
            delivery: Delivery::Done,
            sent_at: None,
            result: Some(serde_json::Value::String("x".repeat(10_000))),
            error: None,
            page_after: None,
            main_world: false,
            frames_incomplete: false,
            at: EpochMillis::from_millis(3),
        });
        sink.flush().await?;
        let row = store.operation(id).await?.ok_or("operation not found")?;
        assert!(
            !row.result_truncated,
            "the rolled-back batch's policy holds: the result is kept whole"
        );
        Ok(())
    }

    /// The invariant behind "swept with its runs": no tab link outlives its run, or `run_tabs`
    /// would grow for as long as the cell runs.
    #[tokio::test]
    async fn a_sweep_leaves_no_tab_link_without_its_run() {
        let (_dir, store, sink) = writer().await;
        let day = 24 * 60 * 60 * 1000;
        for (started, ended) in [(0, Some(10)), (8 * day, None)] {
            let run = RunId::new();
            sink.run_started(RunStarted {
                id: run,
                code: String::new(),
                request_id: None,
                task_id: None,
                host_data: None,
                tabs_scope: RunTabsScope::Browser,
                access: None,
                at: EpochMillis::from_millis(started),
            });
            sink.op_started(OperationStarted {
                site: None,
                id: OperationId::new(run, 1),
                parent: None,
                name: "page.title".into(),
                kind: OperationKind::Builtin,
                effect: Effect::Read,
                tab: Some(TabId(3)),
                args: serde_json::Value::Null,
                at: EpochMillis::from_millis(started),
            });
            if let Some(ended) = ended {
                sink.run_ended(RunEnded {
                    id: run,
                    status: RunStatus::Ok,
                    error: None,
                    result: None,
                    replay: None,
                    at: EpochMillis::from_millis(ended),
                });
            }
        }
        let swept = sink
            .sweep(
                RetentionPolicy::default(),
                EpochMillis::from_millis(8 * day + 1),
            )
            .await;
        assert_eq!(swept.ok().map(|swept| swept.runs), Some(1));
        let (orphans, links) = crate::storage::test_faults::tab_link_counts(store.db())
            .await
            .unwrap_or_else(|error| panic!("tab links: {error}"));
        assert_eq!(orphans, 0);
        assert_eq!(links, 1, "the running run keeps its link");
    }

    /// A run's kept downloads live exactly as long as its record.
    #[tokio::test]
    async fn a_swept_runs_kept_downloads_go_with_it() {
        let (dir, store, sink) = writer().await;
        let day = 24 * 60 * 60 * 1000;
        let source = dir.path().join("statement.txt");
        tokio::fs::write(&source, b"balance")
            .await
            .unwrap_or_else(|error| panic!("source: {error}"));
        let (aged, recent) = (RunId::new(), RunId::new());
        for (run, started) in [(aged, 0), (recent, 8 * day)] {
            sink.run_started(RunStarted {
                id: run,
                code: String::new(),
                request_id: None,
                task_id: None,
                host_data: None,
                tabs_scope: RunTabsScope::Browser,
                access: None,
                at: EpochMillis::from_millis(started),
            });
            sink.run_ended(RunEnded {
                id: run,
                status: RunStatus::Ok,
                error: None,
                result: None,
                replay: None,
                at: EpochMillis::from_millis(started + 10),
            });
            store
                .outputs()
                .keep_download(run, 0, &source)
                .await
                .unwrap_or_else(|error| panic!("keep: {error}"));
        }
        let swept = sink
            .sweep(
                RetentionPolicy::default(),
                EpochMillis::from_millis(8 * day + 1),
            )
            .await;
        assert_eq!(swept.ok().map(|swept| swept.runs), Some(1));
        for (run, kept) in [(aged, false), (recent, true)] {
            let found = store
                .outputs()
                .open_download(run, 0)
                .await
                .unwrap_or_else(|error| panic!("open: {error}"));
            assert_eq!(
                found.is_some(),
                kept,
                "only the recent run keeps its download"
            );
        }
    }

    /// Jobs leave only once their batch commits; a rolled-back batch's jobs answer `Dropped`,
    /// so the run still completes.
    #[tokio::test]
    async fn a_rolled_back_batch_sends_no_job_and_its_run_still_completes() {
        let dir = tempfile::tempdir().unwrap_or_else(|error| panic!("tempdir: {error}"));
        let store = TraceStore::open(&dir.path().join("trace.db"))
            .await
            .unwrap_or_else(|error| panic!("open: {error}"));
        let (queue, mut jobs) = screenshot_queue();
        let sink = spawn_writer(
            &store,
            Redactor::new(RedactionLimits::default()),
            WriterConfig::default(),
            Some(queue),
        );
        let mut events = sink.subscribe();
        let run = RunId::new();
        sink.run_started(RunStarted {
            id: run,
            code: String::new(),
            request_id: None,
            task_id: None,
            host_data: None,
            tabs_scope: RunTabsScope::Browser,
            access: None,
            at: EpochMillis::from_millis(1),
        });
        assert!(sink.flush().await.is_ok());
        // Break the next batch: the click's tab link fails and the transaction rolls back.
        let dropped = crate::storage::test_faults::break_table(store.db(), "run_tabs").await;
        assert!(dropped.is_ok());
        let click = OperationId::new(run, 1);
        sink.op_started(OperationStarted {
            site: None,
            id: click,
            parent: None,
            name: "locator.click".into(),
            kind: OperationKind::Builtin,
            effect: Effect::Write,
            tab: Some(TabId(3)),
            args: serde_json::Value::Null,
            at: EpochMillis::from_millis(2),
        });
        sink.op_ended(OperationEnded {
            id: click,
            outcome: Outcome::Ok,
            delivery: Delivery::Done,
            sent_at: None,
            result: None,
            error: None,
            page_after: None,
            main_world: false,
            frames_incomplete: false,
            at: EpochMillis::from_millis(3),
        });
        let lost = sink.flush().await;
        assert!(matches!(lost, Err(TraceError::BatchLost(_))), "{lost:?}");
        assert!(
            jobs.try_recv().is_none(),
            "a job for a rolled-back operation reached the camera"
        );
        sink.run_ended(RunEnded {
            id: run,
            status: RunStatus::Ok,
            error: None,
            result: None,
            replay: None,
            at: EpochMillis::from_millis(4),
        });
        let complete = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                match events.recv().await {
                    Ok(TraceRecordEvent::RunComplete { run: done }) if done == run => break true,
                    Ok(_) => {}
                    Err(_) => break false,
                }
            }
        })
        .await;
        assert_eq!(complete.ok(), Some(true));
        assert!(jobs.try_recv().is_none());
    }

    /// An answer whose batch rolls back is stored by the next batch and counted once: its run
    /// neither waits for it forever nor completes while its other job is still out.
    #[tokio::test]
    async fn an_answer_in_a_rolled_back_batch_is_stored_by_the_next_one()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir().unwrap_or_else(|error| panic!("tempdir: {error}"));
        let store = TraceStore::open(&dir.path().join("trace.db"))
            .await
            .unwrap_or_else(|error| panic!("open: {error}"));
        let (queue, mut jobs) = screenshot_queue();
        let sink = spawn_writer(
            &store,
            Redactor::new(RedactionLimits::default()),
            WriterConfig::default(),
            Some(queue),
        );
        let mut events = sink.subscribe();
        let run = RunId::new();
        sink.run_started(RunStarted {
            id: run,
            code: String::new(),
            request_id: None,
            task_id: None,
            host_data: None,
            tabs_scope: RunTabsScope::Browser,
            access: None,
            at: EpochMillis::from_millis(1),
        });
        let (first, second) = (OperationId::new(run, 1), OperationId::new(run, 2));
        for click in [first, second] {
            sink.op_started(OperationStarted {
                site: None,
                id: click,
                parent: None,
                name: "locator.click".into(),
                kind: OperationKind::Builtin,
                effect: Effect::Write,
                tab: Some(TabId(3)),
                args: serde_json::Value::Null,
                at: EpochMillis::from_millis(2),
            });
            sink.op_ended(OperationEnded {
                id: click,
                outcome: Outcome::Ok,
                delivery: Delivery::Done,
                sent_at: None,
                result: None,
                error: None,
                page_after: None,
                main_world: false,
                frames_incomplete: false,
                at: EpochMillis::from_millis(3),
            });
        }
        sink.run_ended(RunEnded {
            id: run,
            status: RunStatus::Ok,
            error: None,
            result: None,
            replay: None,
            at: EpochMillis::from_millis(4),
        });
        assert!(sink.flush().await.is_ok());
        let (Some(first_job), Some(second_job)) = (jobs.try_recv(), jobs.try_recv()) else {
            panic!("a job per write expected");
        };
        let jpeg = b"\xff\xd8 retry \xff\xd9";
        for job in [&first_job, &second_job] {
            let parent = job.path.parent().ok_or("screenshot path without parent")?;
            tokio::fs::create_dir_all(parent).await?;
            tokio::fs::write(&job.path, jpeg).await?;
        }
        let complete = || {
            let store = store.clone();
            async move {
                store
                    .run_summary(run)
                    .await
                    .ok()
                    .flatten()
                    .map(|run| run.complete)
            }
        };
        // Fail an operation insert beside the answer, rolling back both in one transaction.
        // The next batch must retry the consumed answer without completing the other job.
        assert!(
            crate::storage::test_faults::reject_test_operation(store.db(), true)
                .await
                .is_ok()
        );
        first_job.answer.send(Shot::Taken {
            bytes_len: jpeg.len() as u64,
        });
        sink.op_started(OperationStarted {
            site: None,
            id: OperationId::new(RunId::new(), 1),
            parent: None,
            name: "test.fail".into(),
            kind: OperationKind::Builtin,
            effect: Effect::Read,
            tab: None,
            args: serde_json::Value::Null,
            at: EpochMillis::from_millis(5),
        });
        let lost = sink.flush().await;
        assert!(matches!(lost, Err(TraceError::BatchLost(_))), "{lost:?}");
        assert!(
            crate::storage::test_faults::reject_test_operation(store.db(), false)
                .await
                .is_ok()
        );

        let _ = sink.flush().await;
        assert_eq!(
            store.screenshot(first).await.ok(),
            Some(ShotRead::Jpeg(jpeg.to_vec())),
            "the next batch stored the answer"
        );
        assert_eq!(complete().await, Some(false), "the second job is still out");

        second_job.answer.send(Shot::Taken {
            bytes_len: jpeg.len() as u64,
        });
        let announced = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match events.recv().await {
                    Ok(TraceRecordEvent::RunComplete { run: done }) if done == run => break true,
                    Ok(_) => {}
                    Err(_) => break false,
                }
            }
        })
        .await;
        assert_eq!(announced.ok(), Some(true));
        assert_eq!(complete().await, Some(true));
        assert_eq!(
            store.screenshot(second).await.ok(),
            Some(ShotRead::Jpeg(jpeg.to_vec()))
        );
        Ok(())
    }

    #[tokio::test]
    async fn flush_reports_a_batch_that_was_rolled_back() {
        let (_dir, store, sink) = writer().await;
        // Break the next batch: its run insert fails and the transaction rolls back.
        let dropped = crate::storage::test_faults::break_table(store.db(), "runs").await;
        assert!(dropped.is_ok());
        sink.run_started(RunStarted {
            id: RunId::new(),
            code: String::new(),
            request_id: None,
            task_id: None,
            host_data: None,
            tabs_scope: RunTabsScope::Browser,
            access: None,
            at: EpochMillis::from_millis(1),
        });
        let first = sink.flush().await;
        assert!(matches!(first, Err(TraceError::BatchLost(_))), "{first:?}");
        assert!(sink.flush().await.is_ok(), "the loss is reported once");
    }

    async fn writer_with(
        config: WriterConfig,
        shots: Option<crate::ShotQueue>,
    ) -> Result<(tempfile::TempDir, TraceStore, TraceSink), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let store = TraceStore::open(&dir.path().join("trace.db")).await?;
        let sink = spawn_writer(
            &store,
            Redactor::new(RedactionLimits::default()),
            config,
            shots,
        );
        Ok((dir, store, sink))
    }

    fn started(run: RunId, code: String, host_data: Option<serde_json::Value>) -> RunStarted {
        RunStarted {
            id: run,
            code,
            request_id: None,
            task_id: None,
            host_data,
            tabs_scope: RunTabsScope::Browser,
            access: None,
            at: EpochMillis::from_millis(1),
        }
    }

    fn op_start(id: OperationId, name: &str, args: serde_json::Value) -> OperationStarted {
        OperationStarted {
            site: None,
            id,
            parent: None,
            name: name.into(),
            kind: OperationKind::Builtin,
            effect: Effect::Read,
            tab: None,
            args,
            at: EpochMillis::from_millis(2),
        }
    }

    fn op_end(id: OperationId, result: Option<serde_json::Value>) -> OperationEnded {
        OperationEnded {
            id,
            outcome: Outcome::Ok,
            delivery: Delivery::Done,
            sent_at: None,
            result,
            error: None,
            page_after: None,
            main_world: false,
            frames_incomplete: false,
            at: EpochMillis::from_millis(3),
        }
    }

    /// Raw inputs are bounded before they sit in the writer's queue or an open run, while the
    /// stored records keep the same contract as before: clipped values, truncation flags and the
    /// counted notes marker.
    #[tokio::test]
    async fn ingress_bounds_oversized_code_args_notes_and_results()
    -> Result<(), Box<dyn std::error::Error>> {
        let (_dir, store, sink) = writer().await;
        let run = RunId::new();
        let first = OperationId::new(run, 1);
        let second = OperationId::new(run, 2);
        sink.run_started(started(
            run,
            "c".repeat(100_000),
            Some(serde_json::json!({"blob": "h".repeat(5_000)})),
        ));
        sink.op_started(op_start(
            first,
            "locator.click",
            serde_json::json!({"text": "a".repeat(300_000)}),
        ));
        let notes: Vec<String> = (0..70).map(|_| "n".repeat(1_500)).collect();
        sink.op_notes(first, notes);
        sink.op_ended(op_end(
            first,
            Some(serde_json::json!({"out": "r".repeat(300_000)})),
        ));
        sink.op_started(op_start(second, "page.title", serde_json::Value::Null));
        sink.op_ended(op_end(
            second,
            Some(serde_json::json!("small-ish ".repeat(1_000))),
        ));
        sink.run_ended(RunEnded {
            id: run,
            status: RunStatus::Ok,
            error: None,
            result: Some(serde_json::json!("z".repeat(300_000))),
            replay: None,
            at: EpochMillis::from_millis(4),
        });
        sink.flush().await?;

        let detail = store.run(run).await?.ok_or("run missing")?;
        let code = detail.code.as_deref().ok_or("code missing")?;
        assert!(code.len() <= 64 * 1024, "code kept {} bytes", code.len());
        assert!(detail.code_truncated, "the clipped code stays marked");
        assert!(
            detail.host_data.is_some(),
            "host data is bounded, not discarded"
        );
        assert!(
            detail
                .host_data
                .as_ref()
                .and_then(|data| data.get("blob"))
                .and_then(serde_json::Value::as_str)
                .is_some_and(|blob| blob.len() < 5_000),
            "host data was bounded at ingress"
        );
        assert!(detail.result.is_some());
        assert!(detail.result_truncated);

        let row = store
            .operation(first)
            .await?
            .ok_or("first operation missing")?;
        assert!(row.args.is_some());
        assert!(row.args_truncated, "the pre-clipped arguments stay marked");
        assert!(row.result.is_some());
        assert!(row.result_truncated, "the pre-clipped result stays marked");
        assert_eq!(row.notes.len(), 65, "64 kept lines and the counted marker");
        assert!(
            row.notes.iter().take(64).all(|line| line.len() <= 1024),
            "each kept note line is clipped at ingress"
        );
        assert_eq!(row.notes.last().map(String::as_str), Some("…[+6 lines]"));

        let row = store
            .operation(second)
            .await?
            .ok_or("second operation missing")?;
        assert!(row.result.is_some());
        assert!(
            row.result_truncated,
            "a value bounded only by the end redactor keeps its flag"
        );
        Ok(())
    }

    #[test]
    fn finalize_notes_counts_lines_dropped_by_the_line_cap() {
        let notes: Vec<String> = (0..70).map(|index| format!("line-{index}")).collect();
        let kept = finalize_notes(notes, 0);
        assert_eq!(kept.len(), 65, "64 kept lines and the overflow marker");
        assert_eq!(kept[0], "line-0");
        assert_eq!(kept[63], "line-63");
        assert_eq!(kept[64], "…[+6 lines]");

        let kept = finalize_notes((0..66).map(|index| format!("line-{index}")).collect(), 4);
        assert_eq!(kept.len(), 65);
        assert_eq!(kept[64], "…[+6 lines]");
    }

    #[tokio::test]
    async fn notes_overflow_accumulates_across_calls_and_bounds_kept_lines()
    -> Result<(), Box<dyn std::error::Error>> {
        let (_dir, store, sink) = writer().await;
        let run = RunId::new();
        let op = OperationId::new(run, 1);
        sink.run_started(started(run, "x".into(), None));
        sink.op_started(op_start(op, "page.title", serde_json::Value::Null));
        sink.op_notes(op, (0..50).map(|index| format!("first-{index}")).collect());
        sink.op_notes(op, (0..50).map(|index| format!("second-{index}")).collect());
        sink.op_ended(op_end(op, None));
        sink.run_ended(RunEnded {
            id: run,
            status: RunStatus::Ok,
            error: None,
            result: None,
            replay: None,
            at: EpochMillis::from_millis(4),
        });
        sink.flush().await?;

        let row = store.operation(op).await?.ok_or("operation missing")?;
        assert_eq!(row.notes.len(), 65, "64 kept lines and the counted marker");
        assert_eq!(row.notes[0], "first-0");
        assert_eq!(row.notes[63], "second-13");
        assert_eq!(row.notes[64], "…[+36 lines]");
        Ok(())
    }

    /// A stalled writer's byte budget sheds optional payloads first, then drops the operation
    /// event and counts it as the run's gap. Lifecycle events and the run's terminal row survive.
    #[tokio::test]
    async fn backlog_byte_budget_sheds_values_then_counts_dropped_events()
    -> Result<(), Box<dyn std::error::Error>> {
        let (_dir, store, sink) = writer_with(
            WriterConfig {
                max_backlog_bytes: 1024,
                batch_window: Duration::from_millis(400),
                ..WriterConfig::default()
            },
            None,
        )
        .await?;
        let run = RunId::new();
        let first = OperationId::new(run, 1);
        let second = OperationId::new(run, 2);
        sink.run_started(started(run, String::new(), None));
        sink.op_started(op_start(
            first,
            "locator.click",
            serde_json::json!("a".repeat(50_000)),
        ));
        sink.op_ended(op_end(first, None));
        sink.op_started(op_start(second, "page.title", serde_json::Value::Null));
        sink.op_ended(OperationEnded {
            id: second,
            outcome: Outcome::Error,
            delivery: Delivery::Done,
            sent_at: None,
            result: None,
            error: Some(crate::ErrorRecord {
                diagnostic_code: None,
                owner: crate::ErrorOwner::Neo,
                code: "host_error".into(),
                message: "m".repeat(2_000),
                host_code: None,
                retryable: false,
                operation_id: None,
                cover: None,
            }),
            page_after: None,
            main_world: false,
            frames_incomplete: false,
            at: EpochMillis::from_millis(3),
        });
        sink.run_ended(RunEnded {
            id: run,
            status: RunStatus::Ok,
            error: None,
            result: None,
            replay: None,
            at: EpochMillis::from_millis(4),
        });
        sink.flush().await?;

        assert_eq!(sink.writer_values_dropped(), 1, "the arguments were shed");
        assert_eq!(sink.writer_events_dropped(), 1, "the oversized end dropped");
        let detail = store.run(run).await?.ok_or("run missing")?;
        assert_eq!(
            detail.summary.status,
            RunStatus::Ok,
            "the run still settled"
        );
        assert_eq!(
            detail.summary.trace_gaps, 1,
            "the lost operation event is a gap"
        );
        let row = detail
            .operations
            .iter()
            .find(|row| row.id == first)
            .ok_or("first row missing")?;
        assert!(
            row.args.is_none() || row.args.as_ref().is_some_and(serde_json::Value::is_null),
            "the stored payload is the shed one: {:?}",
            row.args
        );
        assert!(!row.args_truncated);
        let row = detail
            .operations
            .iter()
            .find(|row| row.id == second)
            .ok_or("second row missing")?;
        assert_eq!(
            row.outcome,
            Some(Outcome::Cancelled),
            "the dropped end left its operation for the run end to cancel"
        );
        Ok(())
    }

    /// The per-event cap is separate from the backlog budget: after the optional payload is shed,
    /// an event still too heavy is dropped, and another event that fits keeps its value shed.
    #[tokio::test]
    async fn max_event_bytes_drops_heavy_events_after_shedding_their_values()
    -> Result<(), Box<dyn std::error::Error>> {
        let (_dir, store, sink) = writer_with(
            WriterConfig {
                max_event_bytes: 512,
                max_backlog_bytes: 0,
                ..WriterConfig::default()
            },
            None,
        )
        .await?;
        let run = RunId::new();
        let dropped = OperationId::new(run, 1);
        let shed = OperationId::new(run, 2);
        sink.run_started(started(run, String::new(), None));
        sink.op_started(op_start(
            dropped,
            &"n".repeat(1_000),
            serde_json::Value::Null,
        ));
        sink.op_started(op_start(
            shed,
            "locator.click",
            serde_json::json!("a".repeat(5_000)),
        ));
        sink.op_ended(op_end(shed, None));
        sink.run_ended(RunEnded {
            id: run,
            status: RunStatus::Ok,
            error: None,
            result: None,
            replay: None,
            at: EpochMillis::from_millis(4),
        });
        sink.flush().await?;
        assert_eq!(sink.writer_events_dropped(), 1);
        assert_eq!(sink.writer_values_dropped(), 1);
        let detail = store.run(run).await?.ok_or("run missing")?;
        assert_eq!(detail.summary.trace_gaps, 1);
        assert!(detail.operations.iter().all(|row| row.id != dropped));
        let row = detail
            .operations
            .iter()
            .find(|row| row.id == shed)
            .ok_or("shed row missing")?;
        assert!(!row.args_truncated);
        assert!(row.args.is_none() || row.args.as_ref().is_some_and(serde_json::Value::is_null));
        Ok(())
    }

    /// Open runs are capped by count and bytes: the least-recently-active run is finalized with
    /// an explicit timeout row instead of disappearing; when only the current run is left, its
    /// optional operation arguments give way.
    #[tokio::test]
    async fn open_run_caps_abandon_the_oldest_and_shed_arguments()
    -> Result<(), Box<dyn std::error::Error>> {
        let (_dir, store, sink) = writer_with(
            WriterConfig {
                max_open_runs: 2,
                max_open_run_bytes: 0,
                unfinished_run_ttl: Duration::ZERO,
                ..WriterConfig::default()
            },
            None,
        )
        .await?;
        let runs: Vec<RunId> = (0..3).map(|_| RunId::new()).collect();
        for run in &runs {
            sink.run_started(started(*run, "x".into(), None));
        }
        sink.flush().await?;
        assert_eq!(sink.writer_runs_cap_abandoned(), 1);
        assert_eq!(sink.writer_open_runs(), 2);
        let first = store.run(runs[0]).await?.ok_or("first run missing")?;
        assert_eq!(first.summary.status, RunStatus::Timeout);
        let error = first.summary.error.ok_or("abandoned run has no error")?;
        assert_eq!(error.code, "run_abandoned");
        assert!(error.message.contains("open_run_cap"), "{}", error.message);
        assert_eq!(
            store
                .run(runs[1])
                .await?
                .ok_or("second run missing")?
                .summary
                .status,
            RunStatus::Running
        );
        assert_eq!(
            store
                .run(runs[2])
                .await?
                .ok_or("third run missing")?
                .summary
                .status,
            RunStatus::Running
        );

        let (_dir, store, sink) = writer_with(
            WriterConfig {
                max_open_runs: 0,
                max_open_run_bytes: 4_000,
                unfinished_run_ttl: Duration::ZERO,
                ..WriterConfig::default()
            },
            None,
        )
        .await?;
        let first = RunId::new();
        let second = RunId::new();
        sink.run_started(started(first, "a".repeat(3_000), None));
        sink.run_started(started(second, "b".repeat(3_000), None));
        sink.flush().await?;
        assert_eq!(sink.writer_runs_cap_abandoned(), 1);
        let first = store.run(first).await?.ok_or("byte-capped run missing")?;
        assert_eq!(first.summary.status, RunStatus::Timeout);
        assert_eq!(
            first.summary.error.ok_or("error missing")?.code,
            "run_abandoned"
        );
        let op = OperationId::new(second, 1);
        sink.op_started(op_start(
            op,
            "locator.click",
            serde_json::json!("a".repeat(2_000)),
        ));
        sink.op_ended(op_end(op, None));
        sink.flush().await?;
        assert_eq!(
            sink.writer_values_dropped(),
            1,
            "the lone run shed its arguments"
        );
        assert!(sink.writer_open_run_bytes() <= 4_000);
        let row = store.operation(op).await?.ok_or("operation missing")?;
        assert!(!row.args_truncated);
        assert!(row.args.is_none() || row.args.as_ref().is_some_and(serde_json::Value::is_null));
        Ok(())
    }

    /// An unfinished run past the TTL is finalized by the writer's sweep, and its terminal event
    /// is published so readers of the live log hear how it ended.
    #[tokio::test]
    async fn idle_open_run_is_finalized_by_the_ttl_sweep() -> Result<(), Box<dyn std::error::Error>>
    {
        let (_dir, store, sink) = writer_with(
            WriterConfig {
                unfinished_run_ttl: Duration::from_millis(40),
                ..WriterConfig::default()
            },
            None,
        )
        .await?;
        let mut events = sink.subscribe();
        let run = RunId::new();
        sink.run_started(started(run, "x".into(), None));
        sink.flush().await?;
        assert_eq!(sink.writer_open_runs(), 1);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let detail = loop {
            if let Some(detail) = store.run(run).await?
                && detail.summary.status != RunStatus::Running
            {
                break detail;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the TTL sweep never ran"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        assert_eq!(detail.summary.status, RunStatus::Timeout);
        let error = detail.summary.error.ok_or("no abandon error")?;
        assert_eq!(error.code, "run_abandoned");
        assert!(
            error.message.contains("unfinished_run_ttl"),
            "{}",
            error.message
        );
        assert_eq!(sink.writer_runs_ttl_abandoned(), 1);
        assert_eq!(sink.writer_open_runs(), 0);
        let mut announced = false;
        while let Ok(change) = events.try_recv() {
            if let TraceRecordEvent::RunEnded {
                run: ended, status, ..
            } = change
                && ended == run
                && status == RunStatus::Timeout
            {
                announced = true;
            }
        }
        assert!(announced, "the sweep published the run's timeout end");
        Ok(())
    }

    /// A full bounded screenshot queue refuses new jobs with an immediate `Dropped` answer, so
    /// the writer never blocks and the run still settles once the job it holds is answered.
    #[tokio::test]
    async fn full_screenshot_queue_answers_dropped_and_settles_the_run()
    -> Result<(), Box<dyn std::error::Error>> {
        let (queue, mut jobs) = crate::screenshot_queue::screenshot_queue_with_capacity(1);
        let (_dir, store, sink) = writer_with(WriterConfig::default(), Some(queue)).await?;
        let run = RunId::new();
        sink.run_started(started(run, "x".into(), None));
        for (seq, tab) in [(1u32, TabId(1)), (2, TabId(2))] {
            let id = OperationId::new(run, seq);
            sink.op_started(OperationStarted {
                site: None,
                id,
                parent: None,
                name: "locator.click".into(),
                kind: OperationKind::Builtin,
                effect: Effect::Write,
                tab: Some(tab),
                args: serde_json::Value::Null,
                at: EpochMillis::from_millis(i64::from(seq)),
            });
            sink.op_ended(op_end(id, None));
        }
        sink.flush().await?;
        sink.flush().await?;
        assert_eq!(sink.writer_screenshot_queue_capacity(), 1);
        assert_eq!(sink.writer_screenshot_queue_depth(), 1);
        assert!(sink.writer_screenshots_dropped() >= 1);
        sink.run_ended(RunEnded {
            id: run,
            status: RunStatus::Ok,
            error: None,
            result: None,
            replay: None,
            at: EpochMillis::from_millis(10),
        });
        sink.flush().await?;
        let job = tokio::time::timeout(Duration::from_secs(5), jobs.recv())
            .await?
            .ok_or("queued job missing")?;
        assert_eq!(job.op, OperationId::new(run, 1));
        assert_eq!(sink.writer_screenshot_queue_depth(), 0);
        job.answer.send(Shot::Dropped);
        sink.flush().await?;
        let detail = store.run(run).await?.ok_or("run missing")?;
        assert!(detail.summary.complete, "every screenshot job settled");
        assert!(jobs.try_recv().is_none(), "no extra job was queued");
        Ok(())
    }

    /// Capacity 0 restores the legacy unbounded queue: every job is held and none is refused.
    #[tokio::test]
    async fn unbounded_screenshot_queue_keeps_every_job() -> Result<(), Box<dyn std::error::Error>>
    {
        let (queue, mut jobs) = crate::screenshot_queue::screenshot_queue_with_capacity(0);
        let (_dir, _store, sink) = writer_with(WriterConfig::default(), Some(queue)).await?;
        assert_eq!(sink.writer_screenshot_queue_capacity(), 0);
        let run = RunId::new();
        sink.run_started(started(run, "x".into(), None));
        for (seq, tab) in [(1u32, TabId(1)), (2, TabId(2))] {
            let id = OperationId::new(run, seq);
            sink.op_started(OperationStarted {
                site: None,
                id,
                parent: None,
                name: "locator.click".into(),
                kind: OperationKind::Builtin,
                effect: Effect::Write,
                tab: Some(tab),
                args: serde_json::Value::Null,
                at: EpochMillis::from_millis(i64::from(seq)),
            });
            sink.op_ended(op_end(id, None));
        }
        sink.flush().await?;
        assert_eq!(sink.writer_screenshot_queue_depth(), 2);
        assert_eq!(sink.writer_screenshots_dropped(), 0);
        for _ in 0..2 {
            let job = tokio::time::timeout(Duration::from_secs(5), jobs.recv())
                .await?
                .ok_or("queued job missing")?;
            job.answer.send(Shot::Dropped);
        }
        sink.flush().await?;
        assert_eq!(sink.writer_screenshot_queue_depth(), 0);
        Ok(())
    }

    /// Live broadcast records over the byte cap are skipped and counted; subscribers never see
    /// an unbounded payload through the ring.
    #[tokio::test]
    async fn broadcast_byte_cap_suppresses_heavy_records() -> Result<(), Box<dyn std::error::Error>>
    {
        let (_dir, _store, sink) = writer_with(
            WriterConfig {
                broadcast_bytes: 1,
                ..WriterConfig::default()
            },
            None,
        )
        .await?;
        let mut events = sink.subscribe();
        let run = RunId::new();
        sink.run_started(started(run, "x".into(), None));
        sink.flush().await?;
        assert!(sink.writer_broadcast_suppressed() >= 1);
        assert!(matches!(
            events.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty)
        ));
        Ok(())
    }

    #[test]
    fn byte_and_count_knobs_parse_suffixes_and_reject_nonsense() {
        assert_eq!(parse_bytes("64MiB"), Some(64 * 1024 * 1024));
        assert_eq!(parse_bytes("32M"), Some(32 * 1024 * 1024));
        assert_eq!(parse_bytes("16mb"), Some(16 * 1024 * 1024));
        assert_eq!(parse_bytes("512KiB"), Some(512 * 1024));
        assert_eq!(parse_bytes("2GiB"), Some(2 * 1024 * 1024 * 1024));
        assert_eq!(parse_bytes("1024"), Some(1024));
        assert_eq!(parse_bytes(" 7 k "), Some(7 * 1024));
        assert_eq!(parse_bytes("0"), Some(0));
        assert_eq!(parse_bytes("-1"), None);
        assert_eq!(parse_bytes("lots"), None);
        assert_eq!(parse_bytes(""), None);
        assert_eq!(parse_count("4096"), Some(4096));
        assert_eq!(parse_count(" 17 "), Some(17));
        assert_eq!(parse_count("-1"), None);
        assert_eq!(parse_count("x"), None);
    }
}
