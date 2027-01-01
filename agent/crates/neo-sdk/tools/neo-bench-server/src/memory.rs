//! Off-request-path memory observation for `neo-bench-server` (P2-2).
//!
//! A small background task samples every `NEO_BENCH_MEMORY_INTERVAL_MS` (default 200 ms):
//! - `/proc/self/status` (`VmRSS`, `VmHWM`, `RssAnon`, `RssFile`, `Threads`), `/proc/self/fd`
//! - `/proc/self/smaps_rollup` (`Pss`, `Anonymous`, `Private_Dirty`) when the kernel exposes it
//! - cgroup v2 `memory.current` / `memory.peak`, or cgroup v1 `memory.usage_in_bytes` /
//!   `memory.max_usage_in_bytes`
//! - the host API's `GET /v1/metrics` Prometheus exposition (Neo's JS heap, queue, registry
//!   gauges and admission/transition/error counters)
//!
//! It keeps a current snapshot plus a resettable window (baseline, peak, delta, counter deltas)
//! and serves it on a loopback HTTP endpoint printed as `memoryUrl` in the ready line, so the
//! benchmark client can reset a baseline before each level and read the peak after it without
//! touching request timing or Neo's request path.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

#[derive(Clone, Copy, Debug, Default)]
struct Counters {
    runs_admitted: u64,
    runs_queued: u64,
    runs_refused_busy: u64,
    runs_refused_oom: u64,
    pressure_transitions: u64,
    errors_total: u64,
}

#[derive(Clone, Copy, Debug, Default)]
struct MetricsSample {
    js_heap_ready_bytes: Option<u64>,
    js_heap_active_bytes: Option<u64>,
    js_realms_ready: Option<u64>,
    js_realms_active: Option<u64>,
    js_pool_target: Option<u64>,
    js_runs_active: Option<u64>,
    js_runs_queued: Option<u64>,
    pressure_state: Option<u64>,
    memory_limit_bytes: Option<u64>,
    trace_sqlite_pool_connections: Option<u64>,
    holder_feed_depth: Option<u64>,
    confirm_queue_depth: Option<u64>,
    request_ledger_entries: Option<u64>,
    tab_registry_tabs: Option<u64>,
    counters: Counters,
}

#[derive(Clone, Debug, Default)]
struct Sample {
    at_ms: u64,
    rss_bytes: u64,
    vm_hwm_bytes: u64,
    anon_bytes: u64,
    file_bytes: u64,
    threads: u64,
    fds: u64,
    pss_bytes: Option<u64>,
    smaps_anonymous_bytes: Option<u64>,
    private_dirty_bytes: Option<u64>,
    cgroup_current_bytes: Option<u64>,
    cgroup_peak_bytes: Option<u64>,
    js_heap_ready_bytes: Option<u64>,
    js_heap_active_bytes: Option<u64>,
    js_realms_ready: Option<u64>,
    js_realms_active: Option<u64>,
    js_pool_target: Option<u64>,
    js_runs_active: Option<u64>,
    js_runs_queued: Option<u64>,
    pressure_state: Option<u64>,
    memory_limit_bytes: Option<u64>,
    trace_sqlite_pool_connections: Option<u64>,
    holder_feed_depth: Option<u64>,
    confirm_queue_depth: Option<u64>,
    request_ledger_entries: Option<u64>,
    tab_registry_tabs: Option<u64>,
    smaps_available: bool,
    cgroup_available: bool,
    metrics_ok: bool,
    counters: Counters,
}

#[derive(Clone, Debug, Default)]
struct Window {
    latest: Sample,
    baseline: Sample,
    peak: Sample,
    samples: u64,
    resets: u64,
    started_ms: u64,
}

#[derive(Debug)]
struct MemoryObserver {
    state: Mutex<Window>,
    host_port: u16,
    token: String,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| {
            u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
        })
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn opt_max(dst: &mut Option<u64>, src: Option<u64>) -> bool {
    let Some(value) = src else {
        return false;
    };
    let previous = *dst;
    *dst = Some(previous.map_or(value, |current| current.max(value)));
    *dst != previous
}

fn max_u64(dst: &mut u64, value: u64) -> bool {
    if value > *dst {
        *dst = value;
        true
    } else {
        false
    }
}

/// Folds one sample into a window's running peak. The peak's `at_ms` describes the moment
/// those maxima were observed, so it only moves when the incoming sample improves some peak
/// field.
fn merge_peak(peak: &mut Sample, sample: Option<&Sample>) {
    let Some(sample) = sample else {
        return;
    };
    let mut improved = false;
    improved |= max_u64(&mut peak.rss_bytes, sample.rss_bytes);
    improved |= max_u64(&mut peak.vm_hwm_bytes, sample.vm_hwm_bytes);
    improved |= max_u64(&mut peak.anon_bytes, sample.anon_bytes);
    improved |= max_u64(&mut peak.file_bytes, sample.file_bytes);
    improved |= max_u64(&mut peak.threads, sample.threads);
    improved |= max_u64(&mut peak.fds, sample.fds);
    improved |= opt_max(&mut peak.pss_bytes, sample.pss_bytes);
    improved |= opt_max(
        &mut peak.smaps_anonymous_bytes,
        sample.smaps_anonymous_bytes,
    );
    improved |= opt_max(&mut peak.private_dirty_bytes, sample.private_dirty_bytes);
    improved |= opt_max(&mut peak.cgroup_current_bytes, sample.cgroup_current_bytes);
    improved |= opt_max(&mut peak.cgroup_peak_bytes, sample.cgroup_peak_bytes);
    improved |= opt_max(&mut peak.js_heap_ready_bytes, sample.js_heap_ready_bytes);
    improved |= opt_max(&mut peak.js_heap_active_bytes, sample.js_heap_active_bytes);
    improved |= opt_max(&mut peak.js_realms_ready, sample.js_realms_ready);
    improved |= opt_max(&mut peak.js_realms_active, sample.js_realms_active);
    improved |= opt_max(&mut peak.js_pool_target, sample.js_pool_target);
    improved |= opt_max(&mut peak.js_runs_active, sample.js_runs_active);
    improved |= opt_max(&mut peak.js_runs_queued, sample.js_runs_queued);
    improved |= opt_max(&mut peak.pressure_state, sample.pressure_state);
    improved |= opt_max(&mut peak.memory_limit_bytes, sample.memory_limit_bytes);
    improved |= opt_max(
        &mut peak.trace_sqlite_pool_connections,
        sample.trace_sqlite_pool_connections,
    );
    improved |= opt_max(&mut peak.holder_feed_depth, sample.holder_feed_depth);
    improved |= opt_max(&mut peak.confirm_queue_depth, sample.confirm_queue_depth);
    improved |= opt_max(
        &mut peak.request_ledger_entries,
        sample.request_ledger_entries,
    );
    improved |= opt_max(&mut peak.tab_registry_tabs, sample.tab_registry_tabs);
    improved |= max_u64(
        &mut peak.counters.runs_admitted,
        sample.counters.runs_admitted,
    );
    improved |= max_u64(
        &mut peak.counters.runs_queued,
        sample.counters.runs_queued,
    );
    improved |= max_u64(
        &mut peak.counters.runs_refused_busy,
        sample.counters.runs_refused_busy,
    );
    improved |= max_u64(
        &mut peak.counters.runs_refused_oom,
        sample.counters.runs_refused_oom,
    );
    improved |= max_u64(
        &mut peak.counters.pressure_transitions,
        sample.counters.pressure_transitions,
    );
    improved |= max_u64(
        &mut peak.counters.errors_total,
        sample.counters.errors_total,
    );
    improved |= sample.smaps_available && !peak.smaps_available;
    improved |= sample.cgroup_available && !peak.cgroup_available;
    improved |= sample.metrics_ok && !peak.metrics_ok;
    peak.smaps_available |= sample.smaps_available;
    peak.cgroup_available |= sample.cgroup_available;
    peak.metrics_ok |= sample.metrics_ok;
    if improved {
        peak.at_ms = sample.at_ms;
    }
}

fn parse_proc_status(text: &str) -> (u64, u64, u64, u64, u64) {
    let mut rss = 0;
    let mut hwm = 0;
    let mut anon = 0;
    let mut file = 0;
    let mut threads = 0;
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
            "VmRSS" => rss = bytes,
            "VmHWM" => hwm = bytes,
            "RssAnon" => anon = bytes,
            "RssFile" => file = bytes,
            "Threads" => threads = value,
            _ => {}
        }
    }
    (rss, hwm, anon, file, threads)
}

fn count_fds() -> u64 {
    std::fs::read_dir("/proc/self/fd").map_or(0, |entries| {
        u64::try_from(entries.filter_map(Result::ok).count()).unwrap_or(u64::MAX)
    })
}

/// Parses the summary fields of `/proc/self/smaps_rollup`: `Pss`, `Anonymous`, `Private_Dirty`
/// (all reported in kB).
fn parse_smaps_rollup(text: &str) -> (Option<u64>, Option<u64>, Option<u64>) {
    let mut pss = None;
    let mut anonymous = None;
    let mut private_dirty = None;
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
            "Pss" => pss = Some(bytes),
            "Anonymous" => anonymous = Some(bytes),
            "Private_Dirty" => private_dirty = Some(bytes),
            _ => {}
        }
    }
    (pss, anonymous, private_dirty)
}

fn read_u64_file(path: &PathBuf) -> Option<u64> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

fn cgroup_candidates() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(text) = std::fs::read_to_string("/proc/self/cgroup") {
        for line in text.lines() {
            let mut parts = line.splitn(3, ':');
            let (Some(hierarchy), Some(controllers), Some(rel)) =
                (parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            let rel = rel.trim_start_matches('/');
            if hierarchy == "0" && controllers.is_empty() {
                // cgroup v2 unified hierarchy.
                dirs.push(if rel.is_empty() {
                    PathBuf::from("/sys/fs/cgroup")
                } else {
                    PathBuf::from("/sys/fs/cgroup").join(rel)
                });
            } else if controllers.split(',').any(|name| name == "memory") {
                // cgroup v1 memory controller.
                dirs.push(if rel.is_empty() {
                    PathBuf::from("/sys/fs/cgroup/memory")
                } else {
                    PathBuf::from("/sys/fs/cgroup/memory").join(rel)
                });
            }
        }
    }
    dirs.push(PathBuf::from("/sys/fs/cgroup"));
    dirs.push(PathBuf::from("/sys/fs/cgroup/memory"));
    dirs
}

/// Reads cgroup memory usage and peak. Returns `(current, peak)`; missing or literal `max`
/// values are `None`.
fn read_cgroup() -> (Option<u64>, Option<u64>) {
    let mut current = None;
    let mut peak = None;
    for dir in cgroup_candidates() {
        if current.is_none() {
            current = read_u64_file(&dir.join("memory.current"))
                .or_else(|| read_u64_file(&dir.join("memory.usage_in_bytes")));
        }
        if peak.is_none() {
            peak = read_u64_file(&dir.join("memory.peak"))
                .or_else(|| read_u64_file(&dir.join("memory.max_usage_in_bytes")));
        }
        if current.is_some() && peak.is_some() {
            break;
        }
    }
    (current, peak)
}

struct ParsedLine {
    name: String,
    labels: BTreeMap<String, String>,
    value: f64,
}

fn parse_metric_line(line: &str) -> Option<ParsedLine> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    // Prometheus expository text may carry an optional trailing timestamp: the value is always
    // the second whitespace-separated token after the series name and labels.
    let mut tokens = line.split_whitespace();
    let series = tokens.next()?;
    let value = tokens.next()?.parse::<f64>().ok()?;
    if !value.is_finite() || value < 0.0 {
        return None;
    }
    let (name, labels) = match series.split_once('{') {
        None => (series.to_owned(), BTreeMap::new()),
        Some((name, rest)) => {
            let inner = rest.strip_suffix('}')?;
            let mut labels = BTreeMap::new();
            for pair in inner.split(',') {
                if pair.is_empty() {
                    continue;
                }
                let (key, quoted) = pair.split_once('=')?;
                let label = quoted.strip_prefix('"')?.strip_suffix('"')?;
                labels.insert(key.to_owned(), label.to_owned());
            }
            (name.to_owned(), labels)
        }
    };
    Some(ParsedLine {
        name,
        labels,
        value,
    })
}

fn as_u64(value: f64) -> u64 {
    if value <= 0.0 {
        0
    } else if value >= u64::MAX as f64 {
        u64::MAX
    } else {
        value as u64
    }
}

/// Parses the Neo memory/queue gauges and admission/transition/error counters out of a
/// Prometheus scrape. Returns `(metrics_ok, sample)`.
fn parse_neo_metrics(text: &str) -> (bool, MetricsSample) {
    let mut sample = MetricsSample::default();
    let mut ok = false;
    let mut pressure_transitions = 0.0;
    let mut errors_total = 0.0;
    for line in text.lines() {
        let Some(parsed) = parse_metric_line(line) else {
            continue;
        };
        let value = as_u64(parsed.value);
        let label = |key: &str| parsed.labels.get(key).map(String::as_str);
        let no_labels = parsed.labels.is_empty();
        match parsed.name.as_str() {
            "neo_process_rss_bytes" if no_labels => ok = true,
            "neo_js_realm_heap_bytes" => match label("neo_js_realm_state") {
                Some("ready") => {
                    sample.js_heap_ready_bytes = Some(value);
                    ok = true;
                }
                Some("active") => {
                    sample.js_heap_active_bytes = Some(value);
                    ok = true;
                }
                _ => {}
            },
            "neo_js_realms_ready" if no_labels => {
                sample.js_realms_ready = Some(value);
                ok = true;
            }
            "neo_js_realms_active" if no_labels => {
                sample.js_realms_active = Some(value);
                ok = true;
            }
            "neo_js_pool_target" if no_labels => sample.js_pool_target = Some(value),
            "neo_js_runs_active" if no_labels => sample.js_runs_active = Some(value),
            "neo_js_runs_queued" if no_labels => sample.js_runs_queued = Some(value),
            "neo_memory_pressure_state" if no_labels => sample.pressure_state = Some(value),
            "neo_memory_limit_bytes" if no_labels => sample.memory_limit_bytes = Some(value),
            "neo_trace_sqlite_pool_connections" if no_labels => {
                sample.trace_sqlite_pool_connections = Some(value);
            }
            "neo_holder_feed_depth" if no_labels => sample.holder_feed_depth = Some(value),
            "neo_confirm_queue_depth" if no_labels => sample.confirm_queue_depth = Some(value),
            "neo_request_ledger_entries" if no_labels => {
                sample.request_ledger_entries = Some(value);
            }
            "neo_tab_registry_entries" => {
                if label("neo_tab_registry_kind") == Some("tabs") {
                    sample.tab_registry_tabs = Some(value);
                    ok = true;
                }
            }
            "neo_runs_admitted_total" => match label("neo_runs_admitted_result") {
                Some("admitted") => sample.counters.runs_admitted = value,
                Some("queued") => sample.counters.runs_queued = value,
                Some("refused_busy") => sample.counters.runs_refused_busy = value,
                Some("refused_oom") => sample.counters.runs_refused_oom = value,
                _ => {}
            },
            "neo_memory_pressure_transitions_total" => {
                pressure_transitions += parsed.value;
            }
            "neo_errors_total" => {
                errors_total += parsed.value;
            }
            _ => {}
        }
    }
    sample.counters.pressure_transitions = as_u64(pressure_transitions);
    sample.counters.errors_total = as_u64(errors_total);
    (ok, sample)
}

async fn scrape_metrics(host_port: u16, token: &str) -> Option<String> {
    let exchange = async {
        let mut stream = TcpStream::connect(("127.0.0.1", host_port)).await.ok()?;
        let request = format!(
            "GET /v1/metrics HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(request.as_bytes()).await.ok()?;
        let mut response = Vec::new();
        stream.read_to_end(&mut response).await.ok()?;
        let text = String::from_utf8_lossy(&response);
        let (head, body) = text.split_once("\r\n\r\n")?;
        let status_ok = head.starts_with("HTTP/1.1 200") || head.starts_with("HTTP/1.0 200");
        status_ok.then(|| body.to_owned())
    };
    tokio::time::timeout(Duration::from_millis(800), exchange)
        .await
        .ok()
        .flatten()
}

async fn sample_once(host_port: u16, token: &str) -> Sample {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let (rss_bytes, vm_hwm_bytes, anon_bytes, file_bytes, threads) = parse_proc_status(&status);
    let fds = count_fds();
    let smaps_text = std::fs::read_to_string("/proc/self/smaps_rollup").ok();
    let smaps_available = smaps_text.is_some();
    let (pss_bytes, smaps_anonymous_bytes, private_dirty_bytes) = smaps_text
        .as_deref()
        .map_or((None, None, None), parse_smaps_rollup);
    let (cgroup_current_bytes, cgroup_peak_bytes) = read_cgroup();
    let cgroup_available = cgroup_current_bytes.is_some() || cgroup_peak_bytes.is_some();
    let (metrics_ok, metrics) = match scrape_metrics(host_port, token).await {
        Some(text) => parse_neo_metrics(&text),
        None => (false, MetricsSample::default()),
    };
    Sample {
        at_ms: now_ms(),
        rss_bytes,
        vm_hwm_bytes,
        anon_bytes,
        file_bytes,
        threads,
        fds,
        pss_bytes,
        smaps_anonymous_bytes,
        private_dirty_bytes,
        cgroup_current_bytes,
        cgroup_peak_bytes,
        js_heap_ready_bytes: metrics.js_heap_ready_bytes,
        js_heap_active_bytes: metrics.js_heap_active_bytes,
        js_realms_ready: metrics.js_realms_ready,
        js_realms_active: metrics.js_realms_active,
        js_pool_target: metrics.js_pool_target,
        js_runs_active: metrics.js_runs_active,
        js_runs_queued: metrics.js_runs_queued,
        pressure_state: metrics.pressure_state,
        memory_limit_bytes: metrics.memory_limit_bytes,
        trace_sqlite_pool_connections: metrics.trace_sqlite_pool_connections,
        holder_feed_depth: metrics.holder_feed_depth,
        confirm_queue_depth: metrics.confirm_queue_depth,
        request_ledger_entries: metrics.request_ledger_entries,
        tab_registry_tabs: metrics.tab_registry_tabs,
        smaps_available,
        cgroup_available,
        metrics_ok,
        counters: metrics.counters,
    }
}

fn counters_json(counters: &Counters) -> Value {
    json!({
        "runsAdmitted": counters.runs_admitted,
        "runsQueued": counters.runs_queued,
        "runsRefusedBusy": counters.runs_refused_busy,
        "runsRefusedOom": counters.runs_refused_oom,
        "pressureTransitions": counters.pressure_transitions,
        "errorsTotal": counters.errors_total,
    })
}

fn counters_delta_json(baseline: &Counters, now: &Counters) -> Value {
    json!({
        "runsAdmitted": now.runs_admitted.saturating_sub(baseline.runs_admitted),
        "runsQueued": now.runs_queued.saturating_sub(baseline.runs_queued),
        "runsRefusedBusy": now.runs_refused_busy.saturating_sub(baseline.runs_refused_busy),
        "runsRefusedOom": now.runs_refused_oom.saturating_sub(baseline.runs_refused_oom),
        "pressureTransitions": now.pressure_transitions.saturating_sub(baseline.pressure_transitions),
        "errorsTotal": now.errors_total.saturating_sub(baseline.errors_total),
    })
}

fn snapshot_json(sample: &Sample) -> Value {
    json!({
        "atMs": sample.at_ms,
        "rssBytes": sample.rss_bytes,
        "vmHwmBytes": sample.vm_hwm_bytes,
        "anonBytes": sample.anon_bytes,
        "fileBytes": sample.file_bytes,
        "threads": sample.threads,
        "fds": sample.fds,
        "pssBytes": sample.pss_bytes,
        "smapsAnonymousBytes": sample.smaps_anonymous_bytes,
        "privateDirtyBytes": sample.private_dirty_bytes,
        "cgroupCurrentBytes": sample.cgroup_current_bytes,
        "cgroupPeakBytes": sample.cgroup_peak_bytes,
        "jsHeapReadyBytes": sample.js_heap_ready_bytes,
        "jsHeapActiveBytes": sample.js_heap_active_bytes,
        "jsRealmsReady": sample.js_realms_ready,
        "jsRealmsActive": sample.js_realms_active,
        "jsPoolTarget": sample.js_pool_target,
        "jsRunsActive": sample.js_runs_active,
        "jsRunsQueued": sample.js_runs_queued,
        "pressureState": sample.pressure_state,
        "memoryLimitBytes": sample.memory_limit_bytes,
        "traceSqlitePoolConnections": sample.trace_sqlite_pool_connections,
        "holderFeedDepth": sample.holder_feed_depth,
        "confirmQueueDepth": sample.confirm_queue_depth,
        "requestLedgerEntries": sample.request_ledger_entries,
        "tabRegistryTabs": sample.tab_registry_tabs,
        "smapsAvailable": sample.smaps_available,
        "cgroupAvailable": sample.cgroup_available,
        "metricsOk": sample.metrics_ok,
        "counters": counters_json(&sample.counters),
    })
}

/// A missing baseline stays missing instead of reading as zero: without a baseline there is no
/// growth to report, and treating it as zero would present the full absolute value as a delta.
fn delta_opt(peak: Option<u64>, baseline: Option<u64>) -> Option<u64> {
    peak.zip(baseline)
        .map(|(peak, baseline)| peak.saturating_sub(baseline))
}

fn window_json(window: &Window) -> Value {
    let peak = &window.peak;
    let baseline = &window.baseline;
    json!({
        "samples": window.samples,
        "elapsedMs": now_ms().saturating_sub(window.started_ms),
        "resets": window.resets,
        "baseline": snapshot_json(baseline),
        "peak": snapshot_json(peak),
        "latest": snapshot_json(&window.latest),
        "delta": {
            "rssBytes": peak.rss_bytes.saturating_sub(baseline.rss_bytes),
            "vmHwmBytes": peak.vm_hwm_bytes.saturating_sub(baseline.vm_hwm_bytes),
            "anonBytes": peak.anon_bytes.saturating_sub(baseline.anon_bytes),
            "fileBytes": peak.file_bytes.saturating_sub(baseline.file_bytes),
            "pssBytes": delta_opt(peak.pss_bytes, baseline.pss_bytes),
            "cgroupCurrentBytes": delta_opt(peak.cgroup_current_bytes, baseline.cgroup_current_bytes),
            "jsHeapReadyBytes": delta_opt(peak.js_heap_ready_bytes, baseline.js_heap_ready_bytes),
            "jsHeapActiveBytes": delta_opt(peak.js_heap_active_bytes, baseline.js_heap_active_bytes),
        },
        "counters": {
            "baseline": counters_json(&baseline.counters),
            "now": counters_json(&window.latest.counters),
            "delta": counters_delta_json(&baseline.counters, &window.latest.counters),
        },
    })
}

fn response_json(observer: &MemoryObserver, reset: bool) -> Value {
    let now = now_ms();
    let mut window = lock(&observer.state);
    if reset {
        window.resets = window.resets.saturating_add(1);
        window.baseline = window.latest.clone();
        window.peak = window.latest.clone();
        window.samples = 0;
        window.started_ms = now;
    }
    json!({
        "now": snapshot_json(&window.latest),
        "window": window_json(&window),
    })
}

impl MemoryObserver {
    fn apply(&self, mut sample: Sample) {
        let mut window = lock(&self.state);
        // Scrapes finish on separate tasks; a slower older sample (or one delayed before
        // taking the lock) must not replace a newer `latest` or move the peak backwards.
        if sample.at_ms < window.latest.at_ms {
            return;
        }
        if !sample.metrics_ok && window.latest.metrics_ok {
            // A failed scrape must not look like every gauge and counter dropped to zero.
            let previous = &window.latest;
            sample.js_heap_ready_bytes = previous.js_heap_ready_bytes;
            sample.js_heap_active_bytes = previous.js_heap_active_bytes;
            sample.js_realms_ready = previous.js_realms_ready;
            sample.js_realms_active = previous.js_realms_active;
            sample.js_pool_target = previous.js_pool_target;
            sample.js_runs_active = previous.js_runs_active;
            sample.js_runs_queued = previous.js_runs_queued;
            sample.pressure_state = previous.pressure_state;
            sample.memory_limit_bytes = previous.memory_limit_bytes;
            sample.trace_sqlite_pool_connections = previous.trace_sqlite_pool_connections;
            sample.holder_feed_depth = previous.holder_feed_depth;
            sample.confirm_queue_depth = previous.confirm_queue_depth;
            sample.request_ledger_entries = previous.request_ledger_entries;
            sample.tab_registry_tabs = previous.tab_registry_tabs;
            sample.counters = previous.counters;
        }
        window.latest = sample.clone();
        window.samples = window.samples.saturating_add(1);
        merge_peak(&mut window.peak, Some(&sample));
    }
}

async fn serve_connection(observer: Arc<MemoryObserver>, mut stream: TcpStream) {
    let mut buffer = vec![0_u8; 4096];
    let read = tokio::time::timeout(Duration::from_secs(2), stream.read(&mut buffer)).await;
    let Ok(Ok(bytes)) = read else {
        return;
    };
    let request = String::from_utf8_lossy(&buffer[..bytes]);
    let mut first = request
        .lines()
        .next()
        .unwrap_or_default()
        .split_whitespace();
    let method = first.next().unwrap_or_default();
    let target = first.next().unwrap_or_default();
    let path = target.split('?').next().unwrap_or(target);
    // Endpoint reads take their own fresh sample before answering, so a baseline or peak never
    // trails the measured wall by up to one background sampling interval.
    let (status, body) = match (method, path) {
        ("GET", "/memory") => {
            let sample = sample_once(observer.host_port, &observer.token).await;
            observer.apply(sample);
            (200, response_json(&observer, false))
        }
        ("POST", "/memory/reset") | ("GET", "/memory/reset") => {
            let sample = sample_once(observer.host_port, &observer.token).await;
            observer.apply(sample);
            (200, response_json(&observer, true))
        }
        _ => (
            404,
            json!({"error": "not found", "routes": ["GET /memory", "POST /memory/reset"]}),
        ),
    };
    let body = body.to_string();
    let reply = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}",
        reason = if status == 200 { "OK" } else { "Not Found" },
        length = body.len(),
    );
    let _ = stream.write_all(reply.as_bytes()).await;
    let _ = stream.shutdown().await;
}

/// Starts the background sampler and the loopback memory endpoint. Returns the URL to print in
/// the server ready line (`http://127.0.0.1:<port>/memory`).
pub async fn start(
    host_port: u16,
    token: String,
    interval: Duration,
) -> Result<String, Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let initial = sample_once(host_port, &token).await;
    let observer = Arc::new(MemoryObserver {
        state: Mutex::new(Window {
            latest: initial.clone(),
            baseline: initial.clone(),
            peak: initial,
            samples: 1,
            resets: 0,
            started_ms: now_ms(),
        }),
        host_port,
        token,
    });

    let serving = Arc::clone(&observer);
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            };
            let observer = Arc::clone(&serving);
            tokio::spawn(async move {
                serve_connection(observer, stream).await;
            });
        }
    });

    let sampling = Arc::clone(&observer);
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(interval).await;
            let sample = sample_once(sampling.host_port, &sampling.token).await;
            sampling.apply(sample);
        }
    });

    Ok(format!("http://{address}/memory"))
}

#[cfg(test)]
mod tests {
    use super::{
        Counters, MemoryObserver, Sample, Window, counters_delta_json, delta_opt, merge_peak,
        parse_neo_metrics, parse_proc_status, parse_smaps_rollup, response_json,
    };
    use std::sync::Mutex;

    #[test]
    fn proc_status_and_smaps_rollup_parse_kib_into_bytes() {
        let status = "Name:\tneo\nVmHWM:\t   4096 kB\nVmRSS:\t   2048 kB\nRssAnon:\t  1024 kB\nRssFile:\t   512 kB\nThreads:\t7\n";
        assert_eq!(
            parse_proc_status(status),
            (2048 * 1024, 4096 * 1024, 1024 * 1024, 512 * 1024, 7)
        );
        let smaps = "Rss: 4096 kB\nPss: 3072 kB\nPss_Dirty: 2048 kB\nAnonymous: 1536 kB\nPrivate_Dirty: 1280 kB\n";
        assert_eq!(
            parse_smaps_rollup(smaps),
            (Some(3072 * 1024), Some(1536 * 1024), Some(1280 * 1024))
        );
    }

    #[test]
    fn neo_metrics_parse_gauges_counters_and_optional_timestamps() {
        let text = "\
# HELP neo_process_rss_bytes Resident memory.
# TYPE neo_process_rss_bytes gauge
neo_process_rss_bytes 123456
neo_js_realm_heap_bytes{neo_js_realm_state=\"ready\"} 1000
neo_js_realm_heap_bytes{neo_js_realm_state=\"active\"} 64000 1700000000000
neo_js_realms_ready 2
neo_js_realms_active 1
neo_js_pool_target 4
neo_js_runs_active 1
neo_js_runs_queued 3
neo_memory_pressure_state 2
neo_memory_limit_bytes 1000000
neo_trace_sqlite_pool_connections 4
neo_tab_registry_entries{neo_tab_registry_kind=\"tabs\"} 5
neo_tab_registry_entries{neo_tab_registry_kind=\"slots\"} 6
neo_holder_feed_depth 9
neo_confirm_queue_depth 1
neo_request_ledger_entries 12
neo_runs_admitted_total{neo_runs_admitted_result=\"admitted\"} 7
neo_runs_admitted_total{neo_runs_admitted_result=\"queued\"} 2
neo_runs_admitted_total{neo_runs_admitted_result=\"refused_busy\"} 1
neo_runs_admitted_total{neo_runs_admitted_result=\"refused_oom\"} 3
neo_memory_pressure_transitions_total{neo_memory_pressure_from=\"normal\",neo_memory_pressure_to=\"pressure\"} 1
neo_memory_pressure_transitions_total{neo_memory_pressure_from=\"pressure\",neo_memory_pressure_to=\"normal\"} 2
neo_errors_total{neo_errors_owner=\"host\"} 4
neo_errors_total{neo_errors_owner=\"neo\"} 5
";
        let (ok, sample) = parse_neo_metrics(text);
        assert!(ok);
        assert_eq!(sample.js_heap_ready_bytes, Some(1000));
        assert_eq!(sample.js_heap_active_bytes, Some(64000));
        assert_eq!(sample.js_realms_ready, Some(2));
        assert_eq!(sample.js_pool_target, Some(4));
        assert_eq!(sample.pressure_state, Some(2));
        assert_eq!(sample.memory_limit_bytes, Some(1_000_000));
        assert_eq!(sample.tab_registry_tabs, Some(5));
        assert_eq!(sample.holder_feed_depth, Some(9));
        assert_eq!(sample.request_ledger_entries, Some(12));
        assert_eq!(sample.counters.runs_admitted, 7);
        assert_eq!(sample.counters.runs_queued, 2);
        assert_eq!(sample.counters.runs_refused_busy, 1);
        assert_eq!(sample.counters.runs_refused_oom, 3);
        assert_eq!(sample.counters.pressure_transitions, 3);
        assert_eq!(sample.counters.errors_total, 9);
    }

    #[test]
    fn peak_merges_fields_and_counter_deltas_saturate() {
        let mut peak = Sample::default();
        let first = Sample {
            rss_bytes: 100,
            threads: 4,
            js_runs_queued: Some(1),
            ..Sample::default()
        };
        let second = Sample {
            rss_bytes: 80,
            threads: 6,
            js_runs_queued: Some(3),
            ..Sample::default()
        };
        merge_peak(&mut peak, Some(&first));
        merge_peak(&mut peak, Some(&second));
        assert_eq!(peak.rss_bytes, 100);
        assert_eq!(peak.threads, 6);
        assert_eq!(peak.js_runs_queued, Some(3));
        let baseline = Counters {
            runs_admitted: 10,
            runs_refused_busy: 2,
            pressure_transitions: 1,
            errors_total: 5,
            ..Counters::default()
        };
        let now = Counters {
            runs_admitted: 15,
            runs_refused_busy: 2,
            pressure_transitions: 1,
            errors_total: 4,
            ..Counters::default()
        };
        let delta = counters_delta_json(&baseline, &now);
        assert_eq!(delta["runsAdmitted"], 5);
        assert_eq!(delta["runsRefusedBusy"], 0);
        assert_eq!(delta["errorsTotal"], 0);
        let mut peak_counters = Sample::default();
        let later = Sample {
            counters: Counters {
                runs_admitted: 42,
                runs_refused_oom: 3,
                ..Counters::default()
            },
            ..Sample::default()
        };
        merge_peak(&mut peak_counters, Some(&second));
        merge_peak(&mut peak_counters, Some(&later));
        assert_eq!(peak_counters.counters.runs_admitted, 42);
        assert_eq!(peak_counters.counters.runs_refused_oom, 3);
    }

    #[test]
    fn peak_timestamp_tracks_only_samples_that_establish_the_peak() {
        let mut peak = Sample::default();
        let first = Sample {
            at_ms: 100,
            rss_bytes: 100,
            threads: 4,
            ..Sample::default()
        };
        let lower = Sample {
            at_ms: 200,
            rss_bytes: 80,
            threads: 3,
            ..Sample::default()
        };
        let higher = Sample {
            at_ms: 300,
            rss_bytes: 120,
            threads: 3,
            ..Sample::default()
        };
        merge_peak(&mut peak, Some(&first));
        assert_eq!(peak.at_ms, 100);
        merge_peak(&mut peak, Some(&lower));
        assert_eq!(
            peak.at_ms, 100,
            "a sample that establishes no new maximum must not move the peak time"
        );
        merge_peak(&mut peak, Some(&higher));
        assert_eq!(peak.at_ms, 300);
        assert_eq!(peak.rss_bytes, 120);
    }

    #[test]
    fn missing_baseline_stays_missing_in_optional_deltas() {
        assert_eq!(delta_opt(Some(100), None), None);
        assert_eq!(delta_opt(None, Some(100)), None);
        assert_eq!(delta_opt(None, None), None);
        assert_eq!(delta_opt(Some(100), Some(40)), Some(60));
        assert_eq!(delta_opt(Some(40), Some(100)), Some(0));
    }

    #[test]
    fn apply_rejects_an_older_sample_so_it_cannot_overwrite_latest_or_peak() {
        let initial = Sample {
            at_ms: 200,
            rss_bytes: 500,
            counters: Counters {
                runs_admitted: 9,
                ..Counters::default()
            },
            ..Sample::default()
        };
        let observer = MemoryObserver {
            state: Mutex::new(Window {
                latest: initial.clone(),
                baseline: initial.clone(),
                peak: initial,
                samples: 1,
                resets: 0,
                started_ms: 0,
            }),
            host_port: 0,
            token: String::new(),
        };
        observer.apply(Sample {
            at_ms: 100,
            rss_bytes: 900,
            counters: Counters {
                runs_admitted: 1,
                ..Counters::default()
            },
            ..Sample::default()
        });
        {
            let window = observer
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            assert_eq!(window.latest.at_ms, 200);
            assert_eq!(window.latest.rss_bytes, 500);
            assert_eq!(window.latest.counters.runs_admitted, 9);
            assert_eq!(window.peak.rss_bytes, 500);
            assert_eq!(window.samples, 1);
        }
        let reset = response_json(&observer, true);
        assert_eq!(
            reset["window"]["baseline"]["atMs"].as_u64(),
            Some(200)
        );
        assert_eq!(
            reset["window"]["baseline"]["rssBytes"].as_u64(),
            Some(500)
        );
        assert_eq!(
            reset["window"]["baseline"]["counters"]["runsAdmitted"].as_u64(),
            Some(9)
        );
    }
}
