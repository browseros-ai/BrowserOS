//! Process, cgroup and component memory sampling for the `neo_*` memory gauges and the governor's
//! pressure state machine (`P2-1`).
//!
//! One small background task samples every `NEO_MEMORY_SAMPLE_INTERVAL_MS` (default 5 s), off the
//! request path. Metric callbacks read only the cached plain-data [`MemorySnapshot`], so a scrape
//! never touches `/proc` or waits on a component lock.
//!
//! ```text
//!  sampler task ─ /proc/self/status (VmRSS, VmHWM, RssAnon, RssFile, Threads)
//!      │         ─ /proc/self/fd count
//!      │         ─ cgroup v2 memory.current/max, or v1 usage/limit
//!      │         ─ governor stats + realm pool stats + ledger + tab registry + holder feed
//!      ├─▶ MemoryGovernor::observe_reading (pressure state machine, transitions, pool trim)
//!      └─▶ cached MemorySnapshot ─ Telemetry::set_memory_source ─ /v1/metrics callbacks
//! ```

use std::sync::{Arc, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::Duration;

use neo_telemetry::{MemorySnapshot, MemorySnapshotSource, Telemetry};
use tokio::time::MissedTickBehavior;
use tokio_util::sync::CancellationToken;

use crate::browser::TabRegistry;
use crate::config::MemoryPolicy;
use crate::host::HolderFeed;
use crate::run::{MemoryGovernor, MemoryReading, RequestLedger};
use crate::runtime::RealmPool;

/// Everything the sampler reads. Cloned handles into the process's one components.
#[derive(Clone)]
pub(crate) struct MemorySamplerParts {
    pub(crate) governor: Arc<MemoryGovernor>,
    pub(crate) realms: RealmPool,
    pub(crate) ledger: Arc<RequestLedger>,
    pub(crate) tabs: Arc<TabRegistry>,
    pub(crate) holders: Option<Arc<HolderFeed>>,
    /// `TraceStore::pool_max()`: SQLite connections configured for the trace store.
    pub(crate) trace_sqlite_pool_connections: u64,
}

/// The process's memory sampler: its cached snapshot and the components it reads.
pub(crate) struct MemorySampler {
    snapshot: Arc<RwLock<MemorySnapshot>>,
    parts: MemorySamplerParts,
}

impl MemorySampler {
    #[must_use]
    pub(crate) fn new(parts: MemorySamplerParts) -> Self {
        Self {
            snapshot: Arc::new(RwLock::new(MemorySnapshot::default())),
            parts,
        }
    }

    /// The cached snapshot, a copy of plain fields only.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn snapshot(&self) -> MemorySnapshot {
        *read(&self.snapshot)
    }

    /// Takes one sample, updates the cache, and feeds the governor's pressure machine.
    pub(crate) fn sample_once(&self) -> MemorySnapshot {
        let proc_status = read_proc_status();
        let fds = count_fds();
        let cgroup = crate::run::cgroup_memory();
        let governor_before = self.parts.governor.stats();
        let pool_before = self.parts.realms.stats();
        let reservation = self.parts.governor.reservation_bytes();
        let active_heap = u64::try_from(governor_before.active_runs)
            .unwrap_or(u64::MAX)
            .saturating_mul(reservation);
        let committed = active_heap.saturating_add(pool_before.ready_heap_bytes);
        let _transition = self.parts.governor.observe_reading(MemoryReading {
            rss_bytes: proc_status.rss_bytes,
            cgroup_current_bytes: cgroup.current_bytes,
            js_committed_bytes: committed,
        });
        let governor = self.parts.governor.stats();
        let pool = self.parts.realms.stats();
        let ledger = self.parts.ledger.stats();
        let tabs = self.parts.tabs.stats();
        let holder_feed_depth = self
            .parts
            .holders
            .as_ref()
            .map_or(0, |feed| feed.stats().depth);
        let budget = governor.budget;
        let snapshot = MemorySnapshot {
            rss_bytes: proc_status.rss_bytes,
            vm_hwm_bytes: proc_status.hwm_bytes,
            anon_bytes: proc_status.anon_bytes,
            file_bytes: proc_status.file_bytes,
            threads: proc_status.threads,
            fds,
            cgroup_current_bytes: cgroup.current_bytes,
            cgroup_max_bytes: cgroup.max_bytes,
            memory_limit_bytes: budget.limit_bytes,
            limit_source: budget.limit_source,
            js_realms_ready: u64::try_from(pool.ready).unwrap_or(u64::MAX),
            js_realms_active: u64::try_from(pool.active).unwrap_or(u64::MAX),
            js_pool_target: u64::try_from(pool.target).unwrap_or(u64::MAX),
            js_ready_heap_bytes: pool.ready_heap_bytes,
            js_active_heap_bytes: active_heap,
            js_runs_active: u64::try_from(governor.active_runs).unwrap_or(u64::MAX),
            js_runs_queued: u64::try_from(governor.queued_runs).unwrap_or(u64::MAX),
            pressure_state: governor.pressure_state,
            trace_sqlite_pool_connections: self.parts.trace_sqlite_pool_connections,
            tab_registry_tabs: u64::try_from(tabs.tabs).unwrap_or(u64::MAX),
            tab_registry_gones: u64::try_from(tabs.gones).unwrap_or(u64::MAX),
            tab_registry_slots: u64::try_from(tabs.slots).unwrap_or(u64::MAX),
            tab_registry_urls: u64::try_from(tabs.urls).unwrap_or(u64::MAX),
            holder_feed_depth: u64::try_from(holder_feed_depth).unwrap_or(u64::MAX),
            request_ledger_entries: u64::try_from(ledger.entries).unwrap_or(u64::MAX),
            confirm_queue_depth: u64::try_from(ledger.confirm_pending).unwrap_or(u64::MAX),
        };
        *write(&self.snapshot) = snapshot;
        snapshot
    }

    /// A callback for [`Telemetry::set_memory_source`] reading only this cached snapshot.
    #[must_use]
    pub(crate) fn source(&self) -> MemorySnapshotSource {
        let snapshot = Arc::clone(&self.snapshot);
        Arc::new(move || *read(&snapshot))
    }

    /// Samples at the configured interval until `shutdown` is cancelled.
    pub(crate) async fn run(self: Arc<Self>, interval: Duration, shutdown: CancellationToken) {
        let mut tick = tokio::time::interval(interval);
        tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        // The start already took one sample; skip the interval's immediate first tick.
        tick.tick().await;
        loop {
            tokio::select! {
                () = shutdown.cancelled() => return,
                _ = tick.tick() => {
                    let _ = self.sample_once();
                }
            }
        }
    }
}

/// Starts the sampler and installs its cached snapshot as telemetry's memory source when
/// `NEO_MEMORY_TELEMETRY` is on. Returns `None` when both telemetry and the policy are off (no
/// reader and no pressure reaction).
pub(crate) fn start(
    parts: MemorySamplerParts,
    telemetry: &Telemetry,
    shutdown: CancellationToken,
) -> Option<Arc<MemorySampler>> {
    let config = parts.governor.config().clone();
    if !config.telemetry_enabled && config.policy == MemoryPolicy::Off {
        return None;
    }
    let sampler = Arc::new(MemorySampler::new(parts));
    let _ = sampler.sample_once();
    if config.telemetry_enabled {
        telemetry.set_memory_source(sampler.source());
    }
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        let run = Arc::clone(&sampler);
        let interval = config.sample_interval;
        handle.spawn(async move { run.run(interval, shutdown).await });
    }
    Some(sampler)
}

/// The sampler's `run`, using the interval and shutdown from its own parts.
impl MemorySampler {
    #[cfg(test)]
    pub(crate) async fn run_configured(self: Arc<Self>, shutdown: CancellationToken) {
        let interval = self.parts.governor.config().sample_interval;
        self.run(interval, shutdown).await;
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ProcStatus {
    rss_bytes: u64,
    hwm_bytes: u64,
    anon_bytes: u64,
    file_bytes: u64,
    threads: u64,
}

fn read_proc_status() -> ProcStatus {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .map_or_else(ProcStatus::default, |text| parse_proc_status(&text))
}

/// Parses the `/proc/self/status` fields the sampler reports. Sizes are printed in kB (KiB).
fn parse_proc_status(text: &str) -> ProcStatus {
    let mut status = ProcStatus::default();
    for line in text.lines() {
        let Some((name, rest)) = line.split_once(':') else {
            continue;
        };
        let mut fields = rest.split_whitespace();
        let Some(value) = fields.next().and_then(|value| value.parse::<u64>().ok()) else {
            continue;
        };
        let bytes = fields
            .next()
            .filter(|unit| unit.eq_ignore_ascii_case("kB"))
            .map_or(value, |_| value.saturating_mul(1024));
        match name {
            "VmRSS" => status.rss_bytes = bytes,
            "VmHWM" => status.hwm_bytes = bytes,
            "RssAnon" => status.anon_bytes = bytes,
            "RssFile" => status.file_bytes = bytes,
            "Threads" => status.threads = value,
            _ => {}
        }
    }
    status
}

fn count_fds() -> u64 {
    let Ok(entries) = std::fs::read_dir("/proc/self/fd") else {
        return 0;
    };
    u64::try_from(entries.filter_map(Result::ok).count()).unwrap_or(0)
}

/// Reads cgroup memory files at `dir` using v2 names (`memory.current`, `memory.max`).
#[cfg(test)]
fn read_cgroup_v2_at(dir: &std::path::Path) -> CgroupFiles {
    CgroupFiles {
        current_bytes: parse_u64_file(&dir.join("memory.current")),
        max_bytes: parse_u64_file(&dir.join("memory.max"))
            .filter(|value| *value > 0 && *value < crate::run::CGROUP_UNLIMITED_FLOOR),
    }
}

/// Reads cgroup memory files at `dir` using v1 names (`memory.usage_in_bytes`,
/// `memory.limit_in_bytes`).
#[cfg(test)]
fn read_cgroup_v1_at(dir: &std::path::Path) -> CgroupFiles {
    CgroupFiles {
        current_bytes: parse_u64_file(&dir.join("memory.usage_in_bytes")),
        max_bytes: parse_u64_file(&dir.join("memory.limit_in_bytes"))
            .filter(|value| *value > 0 && *value < crate::run::CGROUP_UNLIMITED_FLOOR),
    }
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct CgroupFiles {
    current_bytes: Option<u64>,
    max_bytes: Option<u64>,
}

#[cfg(test)]
fn parse_u64_file(path: &std::path::Path) -> Option<u64> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

fn read_lock<'a, T>(lock: &'a RwLock<T>) -> RwLockReadGuard<'a, T> {
    lock.read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn write_lock<'a, T>(lock: &'a RwLock<T>) -> RwLockWriteGuard<'a, T> {
    lock.write()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn read<T>(lock: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    read_lock(lock)
}

fn write<T>(lock: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    write_lock(lock)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use neo_telemetry::{MemoryLimitSource, PressureState, Telemetry, TelemetryConfig};
    use tokio::time::timeout;
    use tokio_util::sync::CancellationToken;

    use super::{
        MemorySampler, MemorySamplerParts, parse_proc_status, read_cgroup_v1_at, read_cgroup_v2_at,
        start,
    };
    use crate::config::{MemoryConfig, MemoryPolicy};
    use crate::run::{MemoryGovernor, RequestLedger};
    use crate::runtime::RealmPool;
    use crate::telemetry_rig::Scrape;
    use crate::test_rig::{TestError, TestRig};

    #[test]
    fn proc_status_parses_kib_fields_and_threads() {
        let text = "Name:\tneo-tests\nVmHWM:\t   4096 kB\nVmRSS:\t   2048 kB\nRssAnon:\t  1024 kB\nRssFile:\t   512 kB\nThreads:\t7\n";
        let status = parse_proc_status(text);
        assert_eq!(status.rss_bytes, 2048 * 1024);
        assert_eq!(status.hwm_bytes, 4096 * 1024);
        assert_eq!(status.anon_bytes, 1024 * 1024);
        assert_eq!(status.file_bytes, 512 * 1024);
        assert_eq!(status.threads, 7);
    }

    #[test]
    fn cgroup_file_helpers_read_v2_and_v1_and_ignore_unlimited() {
        let dir = std::env::temp_dir().join(format!("neo-sampler-cgroup-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        std::fs::write(dir.join("memory.current"), "12345\n").expect("write current");
        std::fs::write(dir.join("memory.max"), "max\n").expect("write max");
        let v2 = read_cgroup_v2_at(&dir);
        assert_eq!(v2.current_bytes, Some(12_345));
        assert_eq!(v2.max_bytes, None, "literal max is unlimited");
        std::fs::write(dir.join("memory.max"), "1073741824\n").expect("write finite max");
        assert_eq!(read_cgroup_v2_at(&dir).max_bytes, Some(1_073_741_824));

        std::fs::write(dir.join("memory.usage_in_bytes"), "6789\n").expect("write usage");
        std::fs::write(dir.join("memory.limit_in_bytes"), "9223372036854771712\n")
            .expect("write unlimited v1");
        let v1 = read_cgroup_v1_at(&dir);
        assert_eq!(v1.current_bytes, Some(6789));
        assert_eq!(v1.max_bytes, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sample_fills_process_cgroup_component_and_registry_fields()
    -> Result<(), crate::test_rig::TestError> {
        crate::test_rig::on_neo_runtime(async {
            let rig = TestRig::new().await?;
            let mut memory = MemoryConfig::default();
            memory.policy = MemoryPolicy::Observe;
            memory.limit_bytes = Some(1024 * 1024 * 1024);
            let governor = MemoryGovernor::for_test(memory.clone(), Some(1024 * 1024 * 1024));
            let realms = RealmPool::new_with_config(&memory);
            let ledger =
                RequestLedger::new(rig.store.clone(), rig.sink.clone(), Default::default());
            let feed = rig
                .holders
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            let parts = MemorySamplerParts {
                governor,
                realms,
                ledger: Arc::clone(&ledger),
                tabs: rig.tabs.clone(),
                holders: Some(feed),
                trace_sqlite_pool_connections: u64::from(rig.store.pool_max()),
            };
            let sampler = MemorySampler::new(parts);
            let snapshot = sampler.sample_once();
            assert!(snapshot.rss_bytes > 0, "the test process has an RSS");
            assert!(snapshot.vm_hwm_bytes >= snapshot.rss_bytes);
            assert!(snapshot.threads >= 1);
            assert!(snapshot.fds > 0);
            assert_eq!(snapshot.memory_limit_bytes, Some(1024 * 1024 * 1024));
            assert_eq!(snapshot.limit_source, MemoryLimitSource::Config);
            assert_eq!(snapshot.pressure_state, PressureState::Normal);
            assert_eq!(
                snapshot.trace_sqlite_pool_connections,
                u64::from(rig.store.pool_max())
            );
            let tabs = rig.tabs.stats();
            assert_eq!(snapshot.tab_registry_tabs, tabs.tabs as u64);
            assert_eq!(snapshot.tab_registry_gones, tabs.gones as u64);
            assert_eq!(snapshot.tab_registry_slots, tabs.slots as u64);
            assert_eq!(snapshot.tab_registry_urls, tabs.urls as u64);
            let ledger_stats = ledger.stats();
            assert_eq!(snapshot.request_ledger_entries, ledger_stats.entries as u64);
            assert_eq!(
                snapshot.confirm_queue_depth,
                ledger_stats.confirm_pending as u64
            );
            assert_eq!(snapshot.holder_feed_depth, 0);
            // The source callback serves exactly the cached copy without resampling.
            let source = sampler.source();
            let cached = source();
            assert_eq!(cached, snapshot);
            Ok(())
        })
    }

    #[test]
    fn sampler_feeds_pressure_transitions_into_the_governor()
    -> Result<(), crate::test_rig::TestError> {
        crate::test_rig::on_neo_runtime(async {
            let rig = TestRig::new().await?;
            let mut memory = MemoryConfig::default();
            memory.policy = MemoryPolicy::Observe;
            memory.limit_bytes = Some(1024);
            memory.thresholds.enter_samples = 1;
            let governor = MemoryGovernor::for_test(memory.clone(), Some(1024));
            let ledger =
                RequestLedger::new(rig.store.clone(), rig.sink.clone(), Default::default());
            let parts = MemorySamplerParts {
                governor: governor.clone(),
                realms: RealmPool::new_with_config(&memory),
                ledger,
                tabs: rig.tabs.clone(),
                holders: None,
                trace_sqlite_pool_connections: 1,
            };
            let sampler = MemorySampler::new(parts);
            // Any real process RSS dwarfs a 1 KiB limit: one sustained sample reaches Critical
            // even in observe policy, which never gates admission.
            let snapshot = sampler.sample_once();
            assert_eq!(snapshot.pressure_state, PressureState::Critical);
            assert_eq!(governor.pressure_state(), PressureState::Critical);
            Ok(())
        })
    }

    #[tokio::test]
    async fn sampler_task_samples_until_shutdown() {
        let rig = TestRig::new().await.expect("rig");
        let mut memory = MemoryConfig::default();
        memory.limit_bytes = Some(512 * 1024 * 1024);
        memory.sample_interval = Duration::from_millis(5);
        let governor = MemoryGovernor::for_test(memory.clone(), Some(512 * 1024 * 1024));
        let ledger = RequestLedger::new(rig.store.clone(), rig.sink.clone(), Default::default());
        let sampler = Arc::new(MemorySampler::new(MemorySamplerParts {
            governor,
            realms: RealmPool::new_with_config(&memory),
            ledger,
            tabs: rig.tabs.clone(),
            holders: None,
            trace_sqlite_pool_connections: 1,
        }));
        let shutdown = CancellationToken::new();
        let task = tokio::spawn(Arc::clone(&sampler).run_configured(shutdown.clone()));
        let mut saw = false;
        timeout(Duration::from_secs(2), async {
            loop {
                if sampler.snapshot().rss_bytes > 0 {
                    saw = true;
                    break;
                }
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await
        .expect("sampler produced a snapshot");
        assert!(saw);
        shutdown.cancel();
        let _ = task.await;
    }

    /// `start` samples once and installs the cached snapshot as the telemetry source, so a
    /// `/v1/metrics` scrape carries the process, limit, pool and registry series with their
    /// labels without touching the sampler's task.
    #[test]
    fn sampler_start_installs_the_metrics_source_for_a_scrape() -> Result<(), TestError> {
        crate::test_rig::on_neo_runtime(async {
            let rig = TestRig::new().await?;
            let limit = 1024 * 1024 * 1024;
            let mut memory = MemoryConfig::default();
            memory.policy = MemoryPolicy::Observe;
            memory.limit_bytes = Some(limit);
            memory.telemetry_enabled = true;
            memory.sample_interval = Duration::from_secs(60);
            let governor = MemoryGovernor::for_test(memory.clone(), Some(limit));
            let ledger =
                RequestLedger::new(rig.store.clone(), rig.sink.clone(), Default::default());
            let trace_pool = u64::from(rig.store.pool_max());
            let parts = MemorySamplerParts {
                governor,
                realms: RealmPool::new_with_config(&memory),
                ledger,
                tabs: rig.tabs.clone(),
                holders: None,
                trace_sqlite_pool_connections: trace_pool,
            };
            let (telemetry, _probe) = Telemetry::in_memory(&TelemetryConfig::default());
            let shutdown = CancellationToken::new();
            let sampler = start(parts, &telemetry, shutdown.clone())
                .ok_or("telemetry enabled: the sampler starts")?;
            assert!(sampler.snapshot().rss_bytes > 0);
            let scrape = Scrape::of(&telemetry)?;
            assert!(
                scrape
                    .whole("neo_process_rss_bytes", &[])
                    .is_some_and(|value| value > 0),
                "process RSS is scraped from the cached snapshot"
            );
            assert_eq!(
                scrape.whole("neo_memory_limit_bytes", &[]),
                Some(limit),
                "the configured limit is served"
            );
            assert_eq!(
                scrape.whole(
                    "neo_memory_limit_source",
                    &[("neo_memory_limit_source", "config")]
                ),
                Some(1),
                "the limit source carries its label"
            );
            assert_eq!(
                scrape.whole("neo_memory_pressure_state", &[]),
                Some(0),
                "normal pressure is zero"
            );
            assert_eq!(
                scrape.whole("neo_trace_sqlite_pool_connections", &[]),
                Some(trace_pool)
            );
            assert_eq!(
                scrape.whole(
                    "neo_js_realm_heap_bytes",
                    &[("neo_js_realm_state", "ready")]
                ),
                Some(0)
            );
            assert_eq!(
                scrape.whole(
                    "neo_js_realm_heap_bytes",
                    &[("neo_js_realm_state", "active")]
                ),
                Some(0)
            );
            for kind in ["tabs", "gones", "slots", "urls"] {
                assert!(
                    scrape
                        .whole(
                            "neo_tab_registry_entries",
                            &[("neo_tab_registry_kind", kind)]
                        )
                        .is_some(),
                    "tab registry kind {kind} is served"
                );
            }
            assert_eq!(scrape.whole("neo_holder_feed_depth", &[]), Some(0));
            assert_eq!(scrape.whole("neo_request_ledger_entries", &[]), Some(0));
            assert_eq!(scrape.whole("neo_confirm_queue_depth", &[]), Some(0));
            shutdown.cancel();
            Ok(())
        })
    }
}
