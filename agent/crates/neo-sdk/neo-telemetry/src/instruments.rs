//! Neo's 16 instruments, as one catalog (wire-contract.md, "Metrics"): the 11 foundational ones,
//! then navigation and CAPTCHA.
//!
//! [`CATALOG`] is the one list of families: name, help, kind, unit and buckets.
//! [`Instruments::new`] takes each instrument's OpenTelemetry name, help, unit and buckets from its
//! entry: the counters and the histograms through one helper each, the in-flight up-down counter,
//! the open-tabs observable up-down counter and the f64 spend counter written out, as their
//! builders differ. The
//! Prometheus renderer (`prometheus.rs`) walks the same list for its `# HELP` / `# TYPE` lines and
//! family order, so the pull door and the OTLP push door cannot drift apart.
//!
//! One set of names, OpenTelemetry's metric naming: dotted names with no unit and no `_total`,
//! namespaced attribute keys, and the registry's `error.type` for an error code. The OTLP door
//! sends them as they are; the scrape renders the Prometheus names OpenTelemetry's compatibility
//! rules derive from them (`prometheus::family_name`), the same ones a collector or Prometheus'
//! own OTLP receiver would give a push, so both doors agree.
//!
//! Labels are closed by the record methods' signatures: each takes only the closed label enums
//! ([`crate::label`]) and the two vocabulary tokens [`OpLabel`] and [`CodeLabel`], which only a
//! lookup in the bound [`Vocabulary`] can mint (their fields are private to this module). No `&str`
//! from a caller reaches a `KeyValue` here, so no caller can add a series: never a URL, host, title,
//! tab, run or task id. Every label value is a `&'static str`, or the integer of an [`HttpStatus`]
//! (100 to 599), so recording allocates nothing.

use std::fmt;
use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use opentelemetry::metrics::{Counter, Histogram, Meter, UpDownCounter};
use opentelemetry::{Key, KeyValue};

use crate::label::{
    CloseReason, ErrorCode, ErrorLabel, ErrorOwner, HttpStatus, OpOutcome, RunStatus, TabOrigin,
};
use crate::memory_metrics::{
    AdmissionResult, MemorySnapshot, MemorySnapshotSource, PressureState, TabRegistryKind,
};
use crate::{CaptchaSolve, Navigated, OpenTabCounts, OpenTabsSource, Vocabulary};

/// How a family is typed in Prometheus text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// A monotonic total; its name ends in `_total`.
    Counter,
    /// A value read as it is now: an up-down counter (`neo.run.active`, `neo.tab.count`).
    Gauge,
    /// A distribution in explicit buckets: `_bucket`, `_sum`, `_count`.
    Histogram,
}

impl Kind {
    /// The `# TYPE` spelling.
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Counter => "counter",
            Self::Gauge => "gauge",
            Self::Histogram => "histogram",
        }
    }
}

/// One metric family. A plain data bag.
#[derive(Debug)]
pub(crate) struct MetricSpec {
    /// The instrument's OpenTelemetry name: the OTLP door sends it, the scrape derives its
    /// Prometheus name from it.
    pub(crate) otel: &'static str,
    /// The `# HELP` text and the OTLP description.
    pub(crate) help: &'static str,
    /// How Prometheus types it.
    pub(crate) kind: Kind,
    /// The OTLP unit, in UCUM as semantic conventions ask: `s` for the durations, a `{thing}`
    /// annotation for a count of things. The scrape name carries a duration's unit as its
    /// `_seconds` suffix; an annotation adds nothing there.
    pub(crate) unit: &'static str,
    /// Bucket upper bounds in seconds, strictly increasing; empty for a non-histogram.
    pub(crate) buckets: &'static [f64],
}

/// Runs: a short script ends well under a second; a run's budget is 5 minutes unless the model
/// asks for more, and never above 15 (`Defaults::RUN_TIMEOUT`, `RUN_TIMEOUT_MAX`), so the last
/// bounds sit on those budgets.
const RUN_BUCKETS: &[f64] = &[
    0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0, 120.0, 300.0, 600.0, 900.0,
];
/// Ops: a local read takes milliseconds, a navigation seconds, a CAPTCHA solve up to 2 minutes.
const OP_BUCKETS: &[f64] = &[
    0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0, 120.0,
];
/// Tabs: from a popup gone in a second to a tab kept open for a day.
const TAB_BUCKETS: &[f64] = &[
    1.0, 10.0, 30.0, 60.0, 300.0, 900.0, 1800.0, 3600.0, 7200.0, 14400.0, 43200.0, 86400.0,
];
/// Admission queue waits: an admitted run normally waits nothing; pressure waits up to the
/// configured queue timeout (15 s by default).
const QUEUE_WAIT_BUCKETS: &[f64] = &[
    0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 15.0, 30.0,
];

const RUNS_TOTAL: MetricSpec = MetricSpec {
    otel: "neo.runs",
    help: "Runs that ended, and calls refused before they became a run, by status and by who \
           must fix the failure.",
    kind: Kind::Counter,
    unit: "{run}",
    buckets: &[],
};
const RUNS_IN_FLIGHT: MetricSpec = MetricSpec {
    otel: "neo.run.active",
    help: "Runs admitted and not yet ended.",
    kind: Kind::Gauge,
    unit: "{run}",
    buckets: &[],
};
const RUN_DURATION: MetricSpec = MetricSpec {
    otel: "neo.run.duration",
    help: "How long each run took, from admission to its end, by status.",
    kind: Kind::Histogram,
    unit: "s",
    buckets: RUN_BUCKETS,
};
const OPERATIONS_TOTAL: MetricSpec = MetricSpec {
    otel: "neo.operations",
    help: "Operations settled, by op (unregistered names count as unknown), status and who must \
           fix the failure.",
    kind: Kind::Counter,
    unit: "{operation}",
    buckets: &[],
};
const OPERATION_DURATION: MetricSpec = MetricSpec {
    otel: "neo.operation.duration",
    help: "How long each operation took, by op and status.",
    kind: Kind::Histogram,
    unit: "s",
    buckets: OP_BUCKETS,
};
const ERRORS_TOTAL: MetricSpec = MetricSpec {
    otel: "neo.errors",
    help: "Failures by who must fix them and their code, each counted once where it is \
           attributed.",
    kind: Kind::Counter,
    unit: "{error}",
    buckets: &[],
};
const TABS_OPEN: MetricSpec = MetricSpec {
    otel: "neo.tab.count",
    help: "Tabs open now, by who opened them.",
    kind: Kind::Gauge,
    unit: "{tab}",
    buckets: &[],
};
const TABS_OPENED_TOTAL: MetricSpec = MetricSpec {
    otel: "neo.tab.opened",
    help: "Tabs Neo registered, by who opened them.",
    kind: Kind::Counter,
    unit: "{tab}",
    buckets: &[],
};
const TABS_CLOSED_TOTAL: MetricSpec = MetricSpec {
    otel: "neo.tab.closed",
    help: "Tabs closed, by who opened them and why they closed.",
    kind: Kind::Counter,
    unit: "{tab}",
    buckets: &[],
};
const TAB_LIFETIME: MetricSpec = MetricSpec {
    otel: "neo.tab.duration",
    help: "How long each closed tab was open, by who opened it and why it closed.",
    kind: Kind::Histogram,
    unit: "s",
    buckets: TAB_BUCKETS,
};
const RENDERER_CRASHES_TOTAL: MetricSpec = MetricSpec {
    otel: "neo.renderer.crashes",
    help: "Renderer crashes, whether or not an op was using the tab.",
    kind: Kind::Counter,
    unit: "{crash}",
    buckets: &[],
};
const NAVIGATIONS_TOTAL: MetricSpec = MetricSpec {
    otel: "neo.navigations",
    help: "Navigations sent to the browser that ended, by the HTTP status their document \
           arrived with, when one was read.",
    kind: Kind::Counter,
    unit: "{navigation}",
    buckets: &[],
};
const NAVIGATION_ERRORS_TOTAL: MetricSpec = MetricSpec {
    otel: "neo.navigation.errors",
    help: "Navigations that failed on the network, by the browser's net error.",
    kind: Kind::Counter,
    unit: "{error}",
    buckets: &[],
};
const CAPTCHA_SOLVES_TOTAL: MetricSpec = MetricSpec {
    otel: "neo.captcha.solves",
    help: "CAPTCHA solves that returned an outcome, by the CAPTCHA found and how the solve ended.",
    kind: Kind::Counter,
    unit: "{solve}",
    buckets: &[],
};
const CAPTCHA_REASONS_TOTAL: MetricSpec = MetricSpec {
    otel: "neo.captcha.reasons",
    help: "CAPTCHA solves that returned an outcome, by why the solve ended as it did.",
    kind: Kind::Counter,
    unit: "{solve}",
    buckets: &[],
};
const CAPTCHA_SPEND_USD_TOTAL: MetricSpec = MetricSpec {
    otel: "neo.captcha.spend",
    help: "US dollars CAPTCHA providers charged, by the provider each solve booked it to.",
    kind: Kind::Counter,
    unit: "{USD}",
    buckets: &[],
};

const PROCESS_RSS: MetricSpec = MetricSpec {
    otel: "neo.process.rss",
    help: "Resident memory of the Neo server process now.",
    kind: Kind::Gauge,
    unit: "By",
    buckets: &[],
};
const PROCESS_VM_HWM: MetricSpec = MetricSpec {
    otel: "neo.process.vm_hwm",
    help: "Peak resident memory of the Neo server process since start.",
    kind: Kind::Gauge,
    unit: "By",
    buckets: &[],
};
const PROCESS_ANON: MetricSpec = MetricSpec {
    otel: "neo.process.anon",
    help: "Anonymous resident memory of the Neo server process now.",
    kind: Kind::Gauge,
    unit: "By",
    buckets: &[],
};
const PROCESS_FILE: MetricSpec = MetricSpec {
    otel: "neo.process.file",
    help: "File-backed resident memory of the Neo server process now.",
    kind: Kind::Gauge,
    unit: "By",
    buckets: &[],
};
const PROCESS_THREADS: MetricSpec = MetricSpec {
    otel: "neo.process.threads",
    help: "Threads in the Neo server process.",
    kind: Kind::Gauge,
    unit: "{thread}",
    buckets: &[],
};
const PROCESS_FDS: MetricSpec = MetricSpec {
    otel: "neo.process.fds",
    help: "Open file descriptors in the Neo server process.",
    kind: Kind::Gauge,
    unit: "{fd}",
    buckets: &[],
};
const CGROUP_MEMORY_CURRENT: MetricSpec = MetricSpec {
    otel: "neo.cgroup.memory.current",
    help: "Memory charged to the process's cgroup now, when a cgroup limit applies.",
    kind: Kind::Gauge,
    unit: "By",
    buckets: &[],
};
const CGROUP_MEMORY_MAX: MetricSpec = MetricSpec {
    otel: "neo.cgroup.memory.max",
    help: "The finite cgroup memory ceiling of the process, when one is set.",
    kind: Kind::Gauge,
    unit: "By",
    buckets: &[],
};
const MEMORY_LIMIT: MetricSpec = MetricSpec {
    otel: "neo.memory.limit",
    help: "Effective memory limit the governor derived, when one is known.",
    kind: Kind::Gauge,
    unit: "By",
    buckets: &[],
};
const MEMORY_LIMIT_SOURCE: MetricSpec = MetricSpec {
    otel: "neo.memory.limit.source",
    help: "Where the effective memory limit came from, one series with value 1.",
    kind: Kind::Gauge,
    unit: "{source}",
    buckets: &[],
};
const JS_REALMS_READY: MetricSpec = MetricSpec {
    otel: "neo.js.realms.ready",
    help: "Fresh JavaScript realms ready in the realm pool.",
    kind: Kind::Gauge,
    unit: "{realm}",
    buckets: &[],
};
const JS_REALMS_ACTIVE: MetricSpec = MetricSpec {
    otel: "neo.js.realms.active",
    help: "Runs holding a JavaScript realm from the realm pool.",
    kind: Kind::Gauge,
    unit: "{realm}",
    buckets: &[],
};
const JS_POOL_TARGET: MetricSpec = MetricSpec {
    otel: "neo.js.pool.target",
    help: "How many fresh JavaScript realms the pool is trying to keep ready.",
    kind: Kind::Gauge,
    unit: "{realm}",
    buckets: &[],
};
const JS_REALM_HEAP: MetricSpec = MetricSpec {
    otel: "neo.js.realm.heap",
    help: "QuickJS heap bytes across realms, by whether the realm is ready or active.",
    kind: Kind::Gauge,
    unit: "By",
    buckets: &[],
};
const JS_RUNS_ACTIVE: MetricSpec = MetricSpec {
    otel: "neo.js.runs.active",
    help: "Runs currently executing in QuickJS.",
    kind: Kind::Gauge,
    unit: "{run}",
    buckets: &[],
};
const JS_RUNS_QUEUED: MetricSpec = MetricSpec {
    otel: "neo.js.runs.queued",
    help: "Fresh runs waiting for a memory governor admission permit.",
    kind: Kind::Gauge,
    unit: "{run}",
    buckets: &[],
};
const RUN_QUEUE_WAIT: MetricSpec = MetricSpec {
    otel: "neo.run.queue.wait",
    help: "How long fresh runs waited for a memory governor admission permit.",
    kind: Kind::Histogram,
    unit: "s",
    buckets: QUEUE_WAIT_BUCKETS,
};
const RUNS_ADMITTED_TOTAL: MetricSpec = MetricSpec {
    otel: "neo.runs.admitted",
    help: "Fresh run admission attempts by their result: admitted, queued, or refused.",
    kind: Kind::Counter,
    unit: "{run}",
    buckets: &[],
};
const MEMORY_PRESSURE_STATE: MetricSpec = MetricSpec {
    otel: "neo.memory.pressure.state",
    help: "Current memory pressure state: 0 normal, 1 watch, 2 pressure, 3 critical.",
    kind: Kind::Gauge,
    unit: "{state}",
    buckets: &[],
};
const MEMORY_PRESSURE_TRANSITIONS: MetricSpec = MetricSpec {
    otel: "neo.memory.pressure.transitions",
    help: "Memory pressure state transitions, by the state left and the state entered.",
    kind: Kind::Counter,
    unit: "{transition}",
    buckets: &[],
};
const TRACE_SQLITE_POOL_CONNECTIONS: MetricSpec = MetricSpec {
    otel: "neo.trace.sqlite.pool.connections",
    help: "SQLite connections configured for the trace store's reader and writer pool.",
    kind: Kind::Gauge,
    unit: "{connection}",
    buckets: &[],
};
const TAB_REGISTRY_ENTRIES: MetricSpec = MetricSpec {
    otel: "neo.tab.registry.entries",
    help: "Entries retained by the tab registry, by kind.",
    kind: Kind::Gauge,
    unit: "{entry}",
    buckets: &[],
};
const HOLDER_FEED_DEPTH: MetricSpec = MetricSpec {
    otel: "neo.holder.feed.depth",
    help: "Notes queued in the bounded holder feed waiting for the holders task.",
    kind: Kind::Gauge,
    unit: "{note}",
    buckets: &[],
};
const REQUEST_LEDGER_ENTRIES: MetricSpec = MetricSpec {
    otel: "neo.request.ledger.entries",
    help: "Request identifiers retained in the request ledger.",
    kind: Kind::Gauge,
    unit: "{entry}",
    buckets: &[],
};
const CONFIRM_QUEUE_DEPTH: MetricSpec = MetricSpec {
    otel: "neo.confirm.queue.depth",
    help: "Ended runs waiting in the request ledger's confirmation queue.",
    kind: Kind::Gauge,
    unit: "{request}",
    buckets: &[],
};

/// Every family, in wire-contract order: the order of the Prometheus text.
pub(crate) const CATALOG: [&MetricSpec; 41] = [
    &RUNS_TOTAL,
    &RUNS_IN_FLIGHT,
    &RUN_DURATION,
    &OPERATIONS_TOTAL,
    &OPERATION_DURATION,
    &ERRORS_TOTAL,
    &TABS_OPEN,
    &TABS_OPENED_TOTAL,
    &TABS_CLOSED_TOTAL,
    &TAB_LIFETIME,
    &RENDERER_CRASHES_TOTAL,
    &NAVIGATIONS_TOTAL,
    &NAVIGATION_ERRORS_TOTAL,
    &CAPTCHA_SOLVES_TOTAL,
    &CAPTCHA_REASONS_TOTAL,
    &CAPTCHA_SPEND_USD_TOTAL,
    &PROCESS_RSS,
    &PROCESS_VM_HWM,
    &PROCESS_ANON,
    &PROCESS_FILE,
    &PROCESS_THREADS,
    &PROCESS_FDS,
    &CGROUP_MEMORY_CURRENT,
    &CGROUP_MEMORY_MAX,
    &MEMORY_LIMIT,
    &MEMORY_LIMIT_SOURCE,
    &JS_REALMS_READY,
    &JS_REALMS_ACTIVE,
    &JS_POOL_TARGET,
    &JS_REALM_HEAP,
    &JS_RUNS_ACTIVE,
    &JS_RUNS_QUEUED,
    &RUN_QUEUE_WAIT,
    &RUNS_ADMITTED_TOTAL,
    &MEMORY_PRESSURE_STATE,
    &MEMORY_PRESSURE_TRANSITIONS,
    &TRACE_SQLITE_POOL_CONNECTIONS,
    &TAB_REGISTRY_ENTRIES,
    &HOLDER_FEED_DEPTH,
    &REQUEST_LEDGER_ENTRIES,
    &CONFIRM_QUEUE_DEPTH,
];

/// One attribute the instruments set, by its OpenTelemetry key. The scrape renders it under the
/// label name the key translates to (`neo.op.name` is `neo_op_name`). A plain data bag.
#[derive(Debug)]
pub(crate) struct Label {
    /// The attribute key.
    pub(crate) otel: &'static str,
}

impl Label {
    const fn key(&self) -> Key {
        Key::from_static_str(self.otel)
    }
}

// The span attributes' keys where a span carries the same value, so a metric and a trace are
// filtered alike; `error.type` is the registry's key for a failure's class, a Neo code or a net
// error, and `http.response.status_code` its key for the status an HTTP response carried.
const RUN_STATUS: Label = Label {
    otel: "neo.run.status",
};
const OP_OUTCOME: Label = Label {
    otel: "neo.op.outcome",
};
const OP_NAME: Label = Label {
    otel: "neo.op.name",
};
const ERROR_OWNER: Label = Label {
    otel: "neo.error.owner",
};
const ERROR_TYPE: Label = Label { otel: "error.type" };
const ORIGIN: Label = Label {
    otel: "neo.tab.origin",
};
const CLOSE_REASON: Label = Label {
    otel: "neo.tab.close_reason",
};
const HTTP_STATUS: Label = Label {
    otel: "http.response.status_code",
};
const CAPTCHA_FAMILY: Label = Label {
    otel: "neo.captcha.family",
};
const CAPTCHA_VERDICT: Label = Label {
    otel: "neo.captcha.verdict",
};
const CAPTCHA_REASON: Label = Label {
    otel: "neo.captcha.reason",
};
const CAPTCHA_PROVIDER: Label = Label {
    otel: "neo.captcha.provider",
};

const MEMORY_LIMIT_SOURCE_LABEL: Label = Label {
    otel: "neo.memory.limit.source",
};
const REALM_STATE: Label = Label {
    otel: "neo.js.realm.state",
};
const ADMITTED_RESULT: Label = Label {
    otel: "neo.runs.admitted.result",
};
const PRESSURE_FROM: Label = Label {
    otel: "neo.memory.pressure.from",
};
const PRESSURE_TO: Label = Label {
    otel: "neo.memory.pressure.to",
};
const REGISTRY_KIND: Label = Label {
    otel: "neo.tab.registry.kind",
};

/// Every attribute the instruments set.
#[cfg(test)]
pub(crate) const LABELS: [&Label; 18] = [
    &RUN_STATUS,
    &OP_OUTCOME,
    &OP_NAME,
    &ERROR_OWNER,
    &ERROR_TYPE,
    &ORIGIN,
    &CLOSE_REASON,
    &HTTP_STATUS,
    &CAPTCHA_FAMILY,
    &CAPTCHA_VERDICT,
    &CAPTCHA_REASON,
    &CAPTCHA_PROVIDER,
    &MEMORY_LIMIT_SOURCE_LABEL,
    &REALM_STATE,
    &ADMITTED_RESULT,
    &PRESSURE_FROM,
    &PRESSURE_TO,
    &REGISTRY_KIND,
];

/// Every origin the open-tabs gauge reports, so each one shows a value, `0` included.
const ORIGINS: [TabOrigin; 3] = [TabOrigin::Agent, TabOrigin::Found, TabOrigin::Neo];

/// A `neo.op.name` value: a name from the bound [`Vocabulary`], or `unknown`. Minted only by
/// [`OpLabel::of`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OpLabel(&'static str);

impl OpLabel {
    /// The label of a call to `name`: the vocabulary's own copy of it, or `unknown` when the
    /// vocabulary is not bound yet or does not list it.
    pub(crate) fn of(vocabulary: Option<&Vocabulary>, name: &str) -> Self {
        Self(vocabulary.map_or(Vocabulary::UNKNOWN, |vocabulary| vocabulary.op_label(name)))
    }

    /// The label's text, which is also the op's span name.
    pub(crate) const fn as_str(self) -> &'static str {
        self.0
    }
}

/// An `error.type` value for one of Neo's codes: one of Neo's codes from the bound [`Vocabulary`], or `unknown`.
/// Minted only by [`CodeLabel::of`], so a code built at run time cannot open a series.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CodeLabel(&'static str);

impl CodeLabel {
    /// The label of `code`, looked up rather than trusted.
    pub(crate) fn of(vocabulary: Option<&Vocabulary>, code: ErrorCode) -> Self {
        Self(vocabulary.map_or(Vocabulary::UNKNOWN, |vocabulary| {
            vocabulary.error_code_label(code.as_str())
        }))
    }
}

/// Where `neo.tab.count` reads the live counts: the source the tab registry set, once set.
///
/// Read by the gauge's callback on whichever thread collects (a scrape's handler, the periodic
/// exporter's own thread), written by [`crate::Telemetry::set_open_tabs`].
#[derive(Default)]
pub(crate) struct OpenTabs(RwLock<Option<OpenTabsSource>>);

impl OpenTabs {
    /// Installs `source`, replacing any earlier one.
    pub(crate) fn set(&self, source: OpenTabsSource) {
        *self.0.write().unwrap_or_else(PoisonError::into_inner) = Some(source);
    }

    /// The counts now, or `None` while no source is set: the gauge then reports nothing, rather
    /// than a zero that would read as "no tabs".
    pub(crate) fn read(&self) -> Option<OpenTabCounts> {
        // Taken out of the lock before it runs, so `set` never waits on a slow source. A poisoned
        // lock still holds a whole value (`set` only assigns), so it is read as is.
        let source = self
            .0
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(Arc::clone);
        source.map(|source| source())
    }
}

impl fmt::Debug for OpenTabs {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let set = self
            .0
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some();
        formatter
            .debug_struct("OpenTabs")
            .field("set", &set)
            .finish()
    }
}

/// Where the memory gauges read the sampled snapshot: the source the server set, once set.
#[derive(Default)]
pub(crate) struct MemorySource(RwLock<Option<MemorySnapshotSource>>);

impl MemorySource {
    pub(crate) fn set(&self, source: MemorySnapshotSource) {
        *self.0.write().unwrap_or_else(PoisonError::into_inner) = Some(source);
    }

    pub(crate) fn read(&self) -> Option<MemorySnapshot> {
        let source = self
            .0
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(Arc::clone);
        source.map(|source| source())
    }
}

impl fmt::Debug for MemorySource {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let set = self
            .0
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some();
        formatter
            .debug_struct("MemorySource")
            .field("set", &set)
            .finish()
    }
}

/// The instruments one process records into, built from [`CATALOG`]. The pipeline holds one and
/// calls a record method per event; each method names its family's labels in its signature.
#[derive(Debug)]
pub(crate) struct Instruments {
    runs_total: Counter<u64>,
    runs_in_flight: UpDownCounter<i64>,
    run_duration: Histogram<f64>,
    operations_total: Counter<u64>,
    operation_duration: Histogram<f64>,
    errors_total: Counter<u64>,
    tabs_opened_total: Counter<u64>,
    tabs_closed_total: Counter<u64>,
    tab_lifetime: Histogram<f64>,
    renderer_crashes_total: Counter<u64>,
    navigations_total: Counter<u64>,
    navigation_errors_total: Counter<u64>,
    captcha_solves_total: Counter<u64>,
    captcha_reasons_total: Counter<u64>,
    captcha_spend_usd_total: Counter<f64>,
    run_queue_wait: Histogram<f64>,
    runs_admitted_total: Counter<u64>,
    pressure_transitions_total: Counter<u64>,
}

impl Instruments {
    /// Builds every instrument on `meter`, and registers `neo.tab.count`'s callback over
    /// `open_tabs`. The two unlabelled series start at zero, so a scrape shows them from the
    /// start instead of after the first run or crash.
    pub(crate) fn new(meter: &Meter, open_tabs: Arc<OpenTabs>, memory: Arc<MemorySource>) -> Self {
        let instruments = Self {
            runs_total: counter(meter, &RUNS_TOTAL),
            runs_in_flight: meter
                .i64_up_down_counter(RUNS_IN_FLIGHT.otel)
                .with_description(RUNS_IN_FLIGHT.help)
                .with_unit(RUNS_IN_FLIGHT.unit)
                .build(),
            run_duration: histogram(meter, &RUN_DURATION),
            operations_total: counter(meter, &OPERATIONS_TOTAL),
            operation_duration: histogram(meter, &OPERATION_DURATION),
            errors_total: counter(meter, &ERRORS_TOTAL),
            tabs_opened_total: counter(meter, &TABS_OPENED_TOTAL),
            tabs_closed_total: counter(meter, &TABS_CLOSED_TOTAL),
            tab_lifetime: histogram(meter, &TAB_LIFETIME),
            renderer_crashes_total: counter(meter, &RENDERER_CRASHES_TOTAL),
            navigations_total: counter(meter, &NAVIGATIONS_TOTAL),
            navigation_errors_total: counter(meter, &NAVIGATION_ERRORS_TOTAL),
            captcha_solves_total: counter(meter, &CAPTCHA_SOLVES_TOTAL),
            captcha_reasons_total: counter(meter, &CAPTCHA_REASONS_TOTAL),
            captcha_spend_usd_total: meter
                .f64_counter(CAPTCHA_SPEND_USD_TOTAL.otel)
                .with_description(CAPTCHA_SPEND_USD_TOTAL.help)
                .with_unit(CAPTCHA_SPEND_USD_TOTAL.unit)
                .build(),
            run_queue_wait: histogram(meter, &RUN_QUEUE_WAIT),
            runs_admitted_total: counter(meter, &RUNS_ADMITTED_TOTAL),
            pressure_transitions_total: counter(meter, &MEMORY_PRESSURE_TRANSITIONS),
        };
        instruments.runs_in_flight.add(0, &[]);
        instruments.renderer_crashes_total.add(0, &[]);
        // An up-down counter, not a gauge: open tabs add up across Neo processes, and OTel keeps
        // the gauge for values that do not (a temperature, a ratio), so a backend may sum this one.
        // Prometheus text types it a gauge either way. The SDK keeps the callback for the meter
        // provider's life; the returned handle has no way to unregister it, so it is not kept.
        // The callback is not wrapped in `catch_unwind` (STYLE.md G16): the tab registry's source
        // is a lock and a count that cannot panic.
        meter
            .i64_observable_up_down_counter(TABS_OPEN.otel)
            .with_description(TABS_OPEN.help)
            .with_unit(TABS_OPEN.unit)
            .with_callback(move |observer| {
                let Some(counts) = open_tabs.read() else {
                    return;
                };
                for origin in ORIGINS {
                    let open = i64::try_from(counts.of(origin)).unwrap_or(i64::MAX);
                    observer.observe(open, &[KeyValue::new(ORIGIN.key(), origin.as_str())]);
                }
            })
            .build();
        register_memory_gauges(meter, &memory);
        instruments
    }

    /// A counted run was admitted: `neo.run.active` +1.
    pub(crate) fn run_started(&self) {
        self.runs_in_flight.add(1, &[]);
    }

    /// A counted run ended: `neo.run.active` -1, `neo.runs` and `neo.run.duration`.
    pub(crate) fn run_ended(&self, status: RunStatus, error: Option<ErrorLabel>, took: Duration) {
        self.runs_in_flight.add(-1, &[]);
        self.run_counted(status, error);
        self.run_duration.record(
            took.as_secs_f64(),
            &[KeyValue::new(RUN_STATUS.key(), status.as_str())],
        );
    }

    /// A call refused before it became a run: `neo.runs` with status `error` alone.
    pub(crate) fn run_refused(&self, error: ErrorLabel) {
        self.run_counted(RunStatus::Error, Some(error));
    }

    fn run_counted(&self, status: RunStatus, error: Option<ErrorLabel>) {
        self.runs_total.add(
            1,
            &[
                KeyValue::new(RUN_STATUS.key(), status.as_str()),
                KeyValue::new(ERROR_OWNER.key(), ErrorLabel::owner_label(error)),
            ],
        );
    }

    /// An op settled: `neo.operations` and `neo.operation.duration`. No `error.type` here:
    /// codes go on `neo.errors` alone, so ops never multiply by codes.
    pub(crate) fn op_settled(
        &self,
        op: OpLabel,
        outcome: OpOutcome,
        error: Option<ErrorLabel>,
        took: Duration,
    ) {
        let op = KeyValue::new(OP_NAME.key(), op.0);
        let status = KeyValue::new(OP_OUTCOME.key(), outcome.as_str());
        self.operation_duration
            .record(took.as_secs_f64(), &[op.clone(), status.clone()]);
        self.operations_total.add(
            1,
            &[
                op,
                status,
                KeyValue::new(ERROR_OWNER.key(), ErrorLabel::owner_label(error)),
            ],
        );
    }

    /// One failure, counted where it is attributed: `neo.errors`.
    pub(crate) fn error_counted(&self, owner: ErrorOwner, code: CodeLabel) {
        self.errors_total.add(
            1,
            &[
                KeyValue::new(ERROR_OWNER.key(), owner.as_str()),
                KeyValue::new(ERROR_TYPE.key(), code.0),
            ],
        );
    }

    /// `neo.tab.opened`.
    pub(crate) fn tab_opened(&self, origin: TabOrigin) {
        self.tabs_opened_total
            .add(1, &[KeyValue::new(ORIGIN.key(), origin.as_str())]);
    }

    /// `neo.tab.closed` and `neo.tab.duration`.
    pub(crate) fn tab_closed(&self, origin: TabOrigin, reason: CloseReason, lifetime: Duration) {
        let labels = [
            KeyValue::new(ORIGIN.key(), origin.as_str()),
            KeyValue::new(CLOSE_REASON.key(), reason.as_str()),
        ];
        self.tabs_closed_total.add(1, &labels);
        self.tab_lifetime.record(lifetime.as_secs_f64(), &labels);
    }

    /// `neo.renderer.crashes`.
    pub(crate) fn renderer_crashed(&self) {
        self.renderer_crashes_total.add(1, &[]);
    }

    /// `neo.navigations`, with `http.response.status_code` only when the document had one, and
    /// `neo.navigation.errors` when the network refused it.
    pub(crate) fn navigated(&self, navigation: Navigated) {
        match navigation.status {
            Some(status) => self
                .navigations_total
                .add(1, &[KeyValue::new(HTTP_STATUS.key(), status_code(status))]),
            None => self.navigations_total.add(1, &[]),
        }
        if let Some(error) = navigation.error {
            self.navigation_errors_total
                .add(1, &[KeyValue::new(ERROR_TYPE.key(), error.as_str())]);
        }
    }

    /// `neo.captcha.solves`, `neo.captcha.reasons` and, for a finite cost above 0,
    /// `neo.captcha.spend`.
    pub(crate) fn captcha_solved(&self, solve: CaptchaSolve) {
        self.captcha_solves_total.add(
            1,
            &[
                KeyValue::new(CAPTCHA_FAMILY.key(), solve.family.as_str()),
                KeyValue::new(CAPTCHA_VERDICT.key(), solve.verdict.as_str()),
            ],
        );
        self.captcha_reasons_total.add(
            1,
            &[KeyValue::new(CAPTCHA_REASON.key(), solve.reason.as_str())],
        );
        if let Some(spend) = solve.spend
            && spend.usd.is_finite()
            && spend.usd > 0.0
        {
            self.captcha_spend_usd_total.add(
                spend.usd,
                &[KeyValue::new(
                    CAPTCHA_PROVIDER.key(),
                    spend.provider.as_str(),
                )],
            );
        }
    }

    /// `neo.run.queue.wait`.
    pub(crate) fn run_queue_wait(&self, waited: Duration) {
        self.run_queue_wait.record(waited.as_secs_f64(), &[]);
    }

    /// `neo.runs.admitted`.
    pub(crate) fn run_admitted(&self, result: AdmissionResult) {
        self.runs_admitted_total
            .add(1, &[KeyValue::new(ADMITTED_RESULT.key(), result.as_str())]);
    }

    /// `neo.memory.pressure.transitions`.
    pub(crate) fn pressure_transition(&self, from: PressureState, to: PressureState) {
        self.pressure_transitions_total.add(
            1,
            &[
                KeyValue::new(PRESSURE_FROM.key(), from.as_str()),
                KeyValue::new(PRESSURE_TO.key(), to.as_str()),
            ],
        );
    }
}

fn gauge_i64(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn observe_i64(
    meter: &Meter,
    spec: &MetricSpec,
    read: impl Fn(&MemorySnapshot) -> i64 + Send + Sync + 'static,
    memory: &Arc<MemorySource>,
) {
    let memory = Arc::clone(memory);
    let read = Arc::new(read);
    meter
        .i64_observable_up_down_counter(spec.otel)
        .with_description(spec.help)
        .with_unit(spec.unit)
        .with_callback(move |observer| {
            let Some(snapshot) = memory.read() else {
                return;
            };
            observer.observe(read(&snapshot), &[]);
        })
        .build();
}

fn register_memory_gauges(meter: &Meter, memory: &Arc<MemorySource>) {
    observe_i64(meter, &PROCESS_RSS, |s| gauge_i64(s.rss_bytes), memory);
    observe_i64(
        meter,
        &PROCESS_VM_HWM,
        |s| gauge_i64(s.vm_hwm_bytes),
        memory,
    );
    observe_i64(meter, &PROCESS_ANON, |s| gauge_i64(s.anon_bytes), memory);
    observe_i64(meter, &PROCESS_FILE, |s| gauge_i64(s.file_bytes), memory);
    observe_i64(meter, &PROCESS_THREADS, |s| gauge_i64(s.threads), memory);
    observe_i64(meter, &PROCESS_FDS, |s| gauge_i64(s.fds), memory);
    // An unset cgroup/limit value reports no series rather than a misleading zero.
    {
        let memory = Arc::clone(memory);
        let instrument = meter
            .i64_observable_up_down_counter(CGROUP_MEMORY_CURRENT.otel)
            .with_description(CGROUP_MEMORY_CURRENT.help)
            .with_unit(CGROUP_MEMORY_CURRENT.unit)
            .with_callback(move |observer| {
                if let Some(value) = memory.read().and_then(|s| s.cgroup_current_bytes) {
                    observer.observe(gauge_i64(value), &[]);
                }
            })
            .build();
        drop(instrument);
    }
    {
        let memory = Arc::clone(memory);
        let instrument = meter
            .i64_observable_up_down_counter(CGROUP_MEMORY_MAX.otel)
            .with_description(CGROUP_MEMORY_MAX.help)
            .with_unit(CGROUP_MEMORY_MAX.unit)
            .with_callback(move |observer| {
                if let Some(value) = memory.read().and_then(|s| s.cgroup_max_bytes) {
                    observer.observe(gauge_i64(value), &[]);
                }
            })
            .build();
        drop(instrument);
    }
    {
        let memory = Arc::clone(memory);
        let instrument = meter
            .i64_observable_up_down_counter(MEMORY_LIMIT.otel)
            .with_description(MEMORY_LIMIT.help)
            .with_unit(MEMORY_LIMIT.unit)
            .with_callback(move |observer| {
                if let Some(value) = memory.read().and_then(|s| s.memory_limit_bytes) {
                    observer.observe(gauge_i64(value), &[]);
                }
            })
            .build();
        drop(instrument);
    }
    {
        let memory = Arc::clone(memory);
        let instrument = meter
            .i64_observable_up_down_counter(MEMORY_LIMIT_SOURCE.otel)
            .with_description(MEMORY_LIMIT_SOURCE.help)
            .with_unit(MEMORY_LIMIT_SOURCE.unit)
            .with_callback(move |observer| {
                if let Some(snapshot) = memory.read() {
                    observer.observe(
                        1,
                        &[KeyValue::new(
                            MEMORY_LIMIT_SOURCE_LABEL.key(),
                            snapshot.limit_source.as_str(),
                        )],
                    );
                }
            })
            .build();
        drop(instrument);
    }
    observe_i64(
        meter,
        &JS_REALMS_READY,
        |s| gauge_i64(s.js_realms_ready),
        memory,
    );
    observe_i64(
        meter,
        &JS_REALMS_ACTIVE,
        |s| gauge_i64(s.js_realms_active),
        memory,
    );
    observe_i64(
        meter,
        &JS_POOL_TARGET,
        |s| gauge_i64(s.js_pool_target),
        memory,
    );
    {
        let memory = Arc::clone(memory);
        let instrument = meter
            .i64_observable_up_down_counter(JS_REALM_HEAP.otel)
            .with_description(JS_REALM_HEAP.help)
            .with_unit(JS_REALM_HEAP.unit)
            .with_callback(move |observer| {
                if let Some(snapshot) = memory.read() {
                    observer.observe(
                        gauge_i64(snapshot.js_ready_heap_bytes),
                        &[KeyValue::new(REALM_STATE.key(), "ready")],
                    );
                    observer.observe(
                        gauge_i64(snapshot.js_active_heap_bytes),
                        &[KeyValue::new(REALM_STATE.key(), "active")],
                    );
                }
            })
            .build();
        drop(instrument);
    }
    observe_i64(
        meter,
        &JS_RUNS_ACTIVE,
        |s| gauge_i64(s.js_runs_active),
        memory,
    );
    observe_i64(
        meter,
        &JS_RUNS_QUEUED,
        |s| gauge_i64(s.js_runs_queued),
        memory,
    );
    observe_i64(
        meter,
        &MEMORY_PRESSURE_STATE,
        |s| s.pressure_state.code(),
        memory,
    );
    observe_i64(
        meter,
        &TRACE_SQLITE_POOL_CONNECTIONS,
        |s| gauge_i64(s.trace_sqlite_pool_connections),
        memory,
    );
    {
        let memory = Arc::clone(memory);
        let instrument = meter
            .i64_observable_up_down_counter(TAB_REGISTRY_ENTRIES.otel)
            .with_description(TAB_REGISTRY_ENTRIES.help)
            .with_unit(TAB_REGISTRY_ENTRIES.unit)
            .with_callback(move |observer| {
                if let Some(snapshot) = memory.read() {
                    let values = [
                        (TabRegistryKind::Tabs, snapshot.tab_registry_tabs),
                        (TabRegistryKind::Gones, snapshot.tab_registry_gones),
                        (TabRegistryKind::Slots, snapshot.tab_registry_slots),
                        (TabRegistryKind::Urls, snapshot.tab_registry_urls),
                    ];
                    for (kind, value) in values {
                        observer.observe(
                            gauge_i64(value),
                            &[KeyValue::new(REGISTRY_KIND.key(), kind.as_str())],
                        );
                    }
                }
            })
            .build();
        drop(instrument);
    }
    observe_i64(
        meter,
        &HOLDER_FEED_DEPTH,
        |s| gauge_i64(s.holder_feed_depth),
        memory,
    );
    observe_i64(
        meter,
        &REQUEST_LEDGER_ENTRIES,
        |s| gauge_i64(s.request_ledger_entries),
        memory,
    );
    observe_i64(
        meter,
        &CONFIRM_QUEUE_DEPTH,
        |s| gauge_i64(s.confirm_queue_depth),
        memory,
    );
}

/// The registry types `http.response.status_code` as an int.
fn status_code(status: HttpStatus) -> i64 {
    i64::from(status.code())
}

fn counter(meter: &Meter, spec: &MetricSpec) -> Counter<u64> {
    meter
        .u64_counter(spec.otel)
        .with_description(spec.help)
        .with_unit(spec.unit)
        .build()
}

fn histogram(meter: &Meter, spec: &MetricSpec) -> Histogram<f64> {
    meter
        .f64_histogram(spec.otel)
        .with_description(spec.help)
        .with_unit(spec.unit)
        .with_boundaries(spec.buckets.to_vec())
        .build()
}

#[cfg(test)]
mod tests {
    use std::error::Error;
    use std::fs;
    use std::path::Path;

    use super::*;
    use crate::prometheus::{family_name, label_name};

    /// wire-contract.md's table, row by row: scrape name, OTLP name, kind, unit.
    const WIRE_CONTRACT: [(&str, &str, Kind, &str); 41] = [
        ("neo_runs_total", "neo.runs", Kind::Counter, "{run}"),
        ("neo_run_active", "neo.run.active", Kind::Gauge, "{run}"),
        (
            "neo_run_duration_seconds",
            "neo.run.duration",
            Kind::Histogram,
            "s",
        ),
        (
            "neo_operations_total",
            "neo.operations",
            Kind::Counter,
            "{operation}",
        ),
        (
            "neo_operation_duration_seconds",
            "neo.operation.duration",
            Kind::Histogram,
            "s",
        ),
        ("neo_errors_total", "neo.errors", Kind::Counter, "{error}"),
        ("neo_tab_count", "neo.tab.count", Kind::Gauge, "{tab}"),
        (
            "neo_tab_opened_total",
            "neo.tab.opened",
            Kind::Counter,
            "{tab}",
        ),
        (
            "neo_tab_closed_total",
            "neo.tab.closed",
            Kind::Counter,
            "{tab}",
        ),
        (
            "neo_tab_duration_seconds",
            "neo.tab.duration",
            Kind::Histogram,
            "s",
        ),
        (
            "neo_renderer_crashes_total",
            "neo.renderer.crashes",
            Kind::Counter,
            "{crash}",
        ),
        (
            "neo_navigations_total",
            "neo.navigations",
            Kind::Counter,
            "{navigation}",
        ),
        (
            "neo_navigation_errors_total",
            "neo.navigation.errors",
            Kind::Counter,
            "{error}",
        ),
        (
            "neo_captcha_solves_total",
            "neo.captcha.solves",
            Kind::Counter,
            "{solve}",
        ),
        (
            "neo_captcha_reasons_total",
            "neo.captcha.reasons",
            Kind::Counter,
            "{solve}",
        ),
        (
            "neo_captcha_spend_total",
            "neo.captcha.spend",
            Kind::Counter,
            "{USD}",
        ),
        (
            "neo_process_rss_bytes",
            "neo.process.rss",
            Kind::Gauge,
            "By",
        ),
        (
            "neo_process_vm_hwm_bytes",
            "neo.process.vm_hwm",
            Kind::Gauge,
            "By",
        ),
        (
            "neo_process_anon_bytes",
            "neo.process.anon",
            Kind::Gauge,
            "By",
        ),
        (
            "neo_process_file_bytes",
            "neo.process.file",
            Kind::Gauge,
            "By",
        ),
        (
            "neo_process_threads",
            "neo.process.threads",
            Kind::Gauge,
            "{thread}",
        ),
        ("neo_process_fds", "neo.process.fds", Kind::Gauge, "{fd}"),
        (
            "neo_cgroup_memory_current_bytes",
            "neo.cgroup.memory.current",
            Kind::Gauge,
            "By",
        ),
        (
            "neo_cgroup_memory_max_bytes",
            "neo.cgroup.memory.max",
            Kind::Gauge,
            "By",
        ),
        (
            "neo_memory_limit_bytes",
            "neo.memory.limit",
            Kind::Gauge,
            "By",
        ),
        (
            "neo_memory_limit_source",
            "neo.memory.limit.source",
            Kind::Gauge,
            "{source}",
        ),
        (
            "neo_js_realms_ready",
            "neo.js.realms.ready",
            Kind::Gauge,
            "{realm}",
        ),
        (
            "neo_js_realms_active",
            "neo.js.realms.active",
            Kind::Gauge,
            "{realm}",
        ),
        (
            "neo_js_pool_target",
            "neo.js.pool.target",
            Kind::Gauge,
            "{realm}",
        ),
        (
            "neo_js_realm_heap_bytes",
            "neo.js.realm.heap",
            Kind::Gauge,
            "By",
        ),
        (
            "neo_js_runs_active",
            "neo.js.runs.active",
            Kind::Gauge,
            "{run}",
        ),
        (
            "neo_js_runs_queued",
            "neo.js.runs.queued",
            Kind::Gauge,
            "{run}",
        ),
        (
            "neo_run_queue_wait_seconds",
            "neo.run.queue.wait",
            Kind::Histogram,
            "s",
        ),
        (
            "neo_runs_admitted_total",
            "neo.runs.admitted",
            Kind::Counter,
            "{run}",
        ),
        (
            "neo_memory_pressure_state",
            "neo.memory.pressure.state",
            Kind::Gauge,
            "{state}",
        ),
        (
            "neo_memory_pressure_transitions_total",
            "neo.memory.pressure.transitions",
            Kind::Counter,
            "{transition}",
        ),
        (
            "neo_trace_sqlite_pool_connections",
            "neo.trace.sqlite.pool.connections",
            Kind::Gauge,
            "{connection}",
        ),
        (
            "neo_tab_registry_entries",
            "neo.tab.registry.entries",
            Kind::Gauge,
            "{entry}",
        ),
        (
            "neo_holder_feed_depth",
            "neo.holder.feed.depth",
            Kind::Gauge,
            "{note}",
        ),
        (
            "neo_request_ledger_entries",
            "neo.request.ledger.entries",
            Kind::Gauge,
            "{entry}",
        ),
        (
            "neo_confirm_queue_depth",
            "neo.confirm.queue.depth",
            Kind::Gauge,
            "{request}",
        ),
    ];

    #[test]
    fn the_catalog_is_the_wire_contract_in_its_order() {
        let catalog: Vec<(String, &str, Kind, &str)> = CATALOG
            .iter()
            .map(|spec| (family_name(spec), spec.otel, spec.kind, spec.unit))
            .collect();
        let contract: Vec<(String, &str, Kind, &str)> = WIRE_CONTRACT
            .iter()
            .map(|&(name, otel, kind, unit)| (name.to_owned(), otel, kind, unit))
            .collect();
        assert_eq!(
            catalog, contract,
            "both doors take names, kinds and units from this list, so it must be the contract's, \
             and each scrape name is the one OpenTelemetry's Prometheus rules derive"
        );
    }

    /// A dotted name of lowercase `snake_case` segments under `neo` (or one of the registry's
    /// namespaces).
    fn dotted(name: &str, namespaces: &[&str]) -> bool {
        let segments: Vec<&str> = name.split('.').collect();
        segments.len() >= 2
            && namespaces.contains(&segments[0])
            && segments.iter().all(|segment| {
                !segment.is_empty()
                    && !segment.starts_with('_')
                    && !segment.ends_with('_')
                    && segment
                        .chars()
                        .all(|character| character.is_ascii_lowercase() || character == '_')
            })
    }

    #[test]
    fn otlp_names_follow_opentelemetry_metric_naming() {
        let mut names: Vec<&str> = CATALOG.iter().map(|spec| spec.otel).collect();
        for spec in CATALOG {
            let name = spec.otel;
            assert!(
                dotted(name, &["neo"]),
                "{name}: dotted lowercase segments under `neo`"
            );
            assert!(
                !name
                    .split(['.', '_'])
                    .any(|word| matches!(word, "total" | "seconds")),
                "{name}: no unit and no `_total` in the name: the exporter derives them"
            );
            let leaf = name.rsplit('.').next().unwrap_or(name);
            match spec.kind {
                // Gauges name their quantity (`rss`, `heap`, `state`, `ready`): an up-down
                // counter is never pluralized and gets no `_total`.
                Kind::Gauge => assert!(
                    !leaf.contains("total"),
                    "{name}: a gauge has no `.total` in its name"
                ),
                // Durations and waits carry their unit `s`; the scrape adds `_seconds`.
                Kind::Histogram => assert!(
                    matches!(leaf, "duration" | "wait"),
                    "{name}: a time is a `.duration` or `.wait`"
                ),
                Kind::Counter => {}
            }
        }
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), CATALOG.len(), "every OTLP name is its own");
    }

    #[test]
    fn the_host_api_contract_names_each_family_and_label_under_both_spellings()
    -> Result<(), Box<dyn Error>> {
        let spec = Path::new(env!("CARGO_MANIFEST_DIR")).join("../neo-sdk-api/openapi.yaml");
        let yaml = fs::read_to_string(spec)?;
        let route: Vec<&str> = yaml
            .lines()
            .skip_while(|line| *line != "  /v1/metrics:")
            .skip(1)
            .take_while(|line| line.is_empty() || line.starts_with("   "))
            .flat_map(str::split_whitespace)
            .collect();
        let route = route.join(" ");
        for spec in CATALOG {
            let pair = format!("`{}` (`{}`)", family_name(spec), spec.otel);
            assert!(route.contains(&pair), "openapi.yaml lists {pair}");
        }
        for label in LABELS {
            let pair = format!("`{}` (`{}`)", label_name(label.otel), label.otel);
            assert!(route.contains(&pair), "openapi.yaml lists the label {pair}");
        }
        Ok(())
    }

    #[test]
    fn every_attribute_key_is_namespaced_and_distinct_once_translated() {
        let mut names: Vec<String> = LABELS
            .iter()
            .map(|label| label_name(label.otel).into_owned())
            .collect();
        for label in LABELS {
            assert!(
                dotted(label.otel, &["neo", "error", "http"]),
                "{}: a namespaced attribute key",
                label.otel
            );
        }
        names.sort_unstable();
        names.dedup();
        assert_eq!(
            names.len(),
            LABELS.len(),
            "no two keys meet under one label name"
        );
    }

    #[test]
    fn units_and_buckets_fit_the_kind() {
        for spec in CATALOG {
            match spec.kind {
                Kind::Histogram => {
                    assert_eq!(spec.unit, "s", "{}: a duration is in seconds", spec.otel);
                    assert!(
                        !spec.buckets.is_empty()
                            && spec.buckets.windows(2).all(|pair| pair[0] < pair[1])
                            && spec
                                .buckets
                                .iter()
                                .all(|bound| bound.is_finite() && *bound > 0.0),
                        "{}: buckets are positive, finite and strictly increasing",
                        spec.otel
                    );
                }
                Kind::Counter | Kind::Gauge => {
                    assert!(
                        spec.buckets.is_empty(),
                        "{}: only a histogram has buckets",
                        spec.otel
                    );
                    let annotation = spec.unit.starts_with('{') && spec.unit.ends_with('}');
                    let bytes_ok = spec.kind == Kind::Gauge && spec.unit == "By";
                    assert!(
                        annotation || bytes_ok,
                        "{}: a counted value has a UCUM annotation, a byte gauge uses `By`",
                        spec.otel
                    );
                }
            }
            assert!(
                spec.help.ends_with('.') && !spec.help.contains('\n'),
                "{}: help is one sentence on one line",
                spec.otel
            );
        }
    }

    #[test]
    fn op_and_code_labels_come_only_from_the_vocabulary() {
        let vocabulary = Vocabulary::new(["page.goto"], ["no_match"]);
        assert_eq!(
            OpLabel::of(Some(&vocabulary), "page.goto"),
            OpLabel("page.goto"),
            "a registered op labels as itself"
        );
        assert_eq!(
            OpLabel::of(Some(&vocabulary), "page.gotoo"),
            OpLabel(Vocabulary::UNKNOWN),
            "anything else is unknown"
        );
        assert_eq!(
            OpLabel::of(None, "page.goto"),
            OpLabel(Vocabulary::UNKNOWN),
            "before the vocabulary is bound, every op is unknown"
        );
        assert_eq!(
            CodeLabel::of(Some(&vocabulary), ErrorCode::new("no_match")),
            CodeLabel("no_match"),
            "one of Neo's codes labels as itself"
        );
        let leaked: &'static str = String::leak("made_up_at_run_time".to_owned());
        assert_eq!(
            CodeLabel::of(Some(&vocabulary), ErrorCode::new(leaked)),
            CodeLabel(Vocabulary::UNKNOWN),
            "a code built at run time cannot open a series"
        );
    }

    #[test]
    fn the_open_tabs_slot_reads_nothing_until_set_then_the_latest_source() {
        let slot = OpenTabs::default();
        assert_eq!(slot.read(), None, "no source: nothing, not zero");
        slot.set(Arc::new(|| OpenTabCounts {
            agent: 1,
            found: 2,
            neo: 3,
        }));
        slot.set(Arc::new(|| OpenTabCounts {
            agent: 4,
            found: 0,
            neo: 1,
        }));
        assert_eq!(
            slot.read(),
            Some(OpenTabCounts {
                agent: 4,
                found: 0,
                neo: 1
            }),
            "a later source replaces the earlier one, and is read at each collection"
        );
    }

    #[test]
    fn the_memory_slot_reads_nothing_until_set_then_the_latest_source() {
        let slot = MemorySource::default();
        assert_eq!(slot.read(), None, "no source: gauges report nothing");
        slot.set(Arc::new(MemorySnapshot::default));
        slot.set(Arc::new(|| MemorySnapshot {
            rss_bytes: 123,
            pressure_state: PressureState::Pressure,
            ..MemorySnapshot::default()
        }));
        let snapshot = slot.read().expect("the latest source is read");
        assert_eq!(snapshot.rss_bytes, 123);
        assert_eq!(snapshot.pressure_state, PressureState::Pressure);
    }
}
