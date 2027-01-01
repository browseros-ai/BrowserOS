//! The memory/queue gauges' snapshot: what Neo's own processes report about retained state.
//!
//! One [`MemorySnapshotSource`] samples `/proc`, cgroup files and component counters off the
//! request path and caches plain numbers; the metric callbacks read that snapshot at each scrape
//! or push and never touch the filesystem or wait on async work.

use std::sync::Arc;

/// Where the effective memory limit came from, as the `neo_memory_limit_source` label.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryLimitSource {
    /// `NEO_MEMORY_LIMIT_BYTES`.
    Config,
    /// cgroup v2 `memory.max`.
    CgroupV2,
    /// cgroup v1 `memory.limit_in_bytes`.
    CgroupV1,
    /// No limit discoverable: observe-only fallback.
    None,
}

impl MemoryLimitSource {
    /// The wire label value.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Config => "config",
            Self::CgroupV2 => "cgroup_v2",
            Self::CgroupV1 => "cgroup_v1",
            Self::None => "none",
        }
    }

    /// Every value, in a fixed order for observability tests.
    pub const ALL: [Self; 4] = [Self::Config, Self::CgroupV2, Self::CgroupV1, Self::None];
}

/// The governor's current pressure state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PressureState {
    /// Normal operation.
    Normal,
    /// Memory watch: reduce optional work and warm-pool growth.
    Watch,
    /// Memory pressure: stop admitting new runs, trim ready realms.
    Pressure,
    /// Critical: refuse new runs, drop ready realms to zero.
    Critical,
}

impl PressureState {
    /// The wire label value for transitions.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Watch => "watch",
            Self::Pressure => "pressure",
            Self::Critical => "critical",
        }
    }

    /// The numeric value of `neo_memory_pressure_state`.
    #[must_use]
    pub const fn code(self) -> i64 {
        match self {
            Self::Normal => 0,
            Self::Watch => 1,
            Self::Pressure => 2,
            Self::Critical => 3,
        }
    }
}

/// The result of one fresh-run admission attempt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdmissionResult {
    /// Admitted immediately.
    Admitted,
    /// Waited for capacity, then admitted.
    Queued,
    /// Refused retryably because the queue timed out or memory pressure paused admission.
    RefusedBusy,
    /// Refused because memory was critical.
    RefusedOom,
}

impl AdmissionResult {
    /// The wire label value.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Admitted => "admitted",
            Self::Queued => "queued",
            Self::RefusedBusy => "refused_busy",
            Self::RefusedOom => "refused_oom",
        }
    }
}

/// The kind of entry counted by `neo_tab_registry_entries`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabRegistryKind {
    /// Open tabs.
    Tabs,
    /// Destroyed bindings still cached by core as gone.
    Gones,
    /// Per-tab type-keyed slots.
    Slots,
    /// Remembered tab URLs.
    Urls,
}

impl TabRegistryKind {
    /// The wire label value.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Tabs => "tabs",
            Self::Gones => "gones",
            Self::Slots => "slots",
            Self::Urls => "urls",
        }
    }

    /// Every kind, in reporting order.
    pub const ALL: [Self; 4] = [Self::Tabs, Self::Gones, Self::Slots, Self::Urls];
}

/// A point-in-time view of memory-related gauges, read from the cached sampler snapshot.
/// Every field is cheap plain data: cloning a snapshot allocates nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemorySnapshot {
    /// Whole-process resident memory (`VmRSS`).
    pub rss_bytes: u64,
    /// Whole-process peak resident memory (`VmHWM`).
    pub vm_hwm_bytes: u64,
    /// Anonymous resident memory (`RssAnon`).
    pub anon_bytes: u64,
    /// File-backed resident memory (`RssFile`).
    pub file_bytes: u64,
    /// Threads in the process.
    pub threads: u64,
    /// Open file descriptors.
    pub fds: u64,
    /// Cgroup current memory charge, when readable.
    pub cgroup_current_bytes: Option<u64>,
    /// Cgroup memory ceiling, when a finite one is set.
    pub cgroup_max_bytes: Option<u64>,
    /// The effective limit the governor derived, when any.
    pub memory_limit_bytes: Option<u64>,
    /// Where the effective limit came from.
    pub limit_source: MemoryLimitSource,
    /// Fresh realms ready in the pool.
    pub js_realms_ready: u64,
    /// Runs holding a realm from the pool.
    pub js_realms_active: u64,
    /// Pool's warm target.
    pub js_pool_target: u64,
    /// Sum of measured QuickJS heap bytes of ready realms.
    pub js_ready_heap_bytes: u64,
    /// Bytes reserved for active runs' JS heaps (committed from the budget).
    pub js_active_heap_bytes: u64,
    /// Runs currently executing in QuickJS.
    pub js_runs_active: u64,
    /// Fresh runs waiting for a governor admission permit.
    pub js_runs_queued: u64,
    /// Current pressure state.
    pub pressure_state: PressureState,
    /// SQLite reader/writer pool connections configured for the trace store.
    pub trace_sqlite_pool_connections: u64,
    /// Tab registry open tabs.
    pub tab_registry_tabs: u64,
    /// Tab registry gone entries.
    pub tab_registry_gones: u64,
    /// Tab registry type-keyed slots.
    pub tab_registry_slots: u64,
    /// Tab registry remembered URLs.
    pub tab_registry_urls: u64,
    /// Current holder feed queue depth.
    pub holder_feed_depth: u64,
    /// Request ledger request-id entries.
    pub request_ledger_entries: u64,
    /// Confirmation queue pending entries.
    pub confirm_queue_depth: u64,
}

impl Default for MemorySnapshot {
    fn default() -> Self {
        Self {
            rss_bytes: 0,
            vm_hwm_bytes: 0,
            anon_bytes: 0,
            file_bytes: 0,
            threads: 0,
            fds: 0,
            cgroup_current_bytes: None,
            cgroup_max_bytes: None,
            memory_limit_bytes: None,
            limit_source: MemoryLimitSource::None,
            js_realms_ready: 0,
            js_realms_active: 0,
            js_pool_target: 0,
            js_ready_heap_bytes: 0,
            js_active_heap_bytes: 0,
            js_runs_active: 0,
            js_runs_queued: 0,
            pressure_state: PressureState::Normal,
            trace_sqlite_pool_connections: 0,
            tab_registry_tabs: 0,
            tab_registry_gones: 0,
            tab_registry_slots: 0,
            tab_registry_urls: 0,
            holder_feed_depth: 0,
            request_ledger_entries: 0,
            confirm_queue_depth: 0,
        }
    }
}

/// Where the gauges read the sampled snapshot: a callback installed once by the server
/// ([`crate::Telemetry::set_memory_source`]). Runs on the collecting thread, so it must be quick
/// and must never block on async work.
pub type MemorySnapshotSource = Arc<dyn Fn() -> MemorySnapshot + Send + Sync>;
