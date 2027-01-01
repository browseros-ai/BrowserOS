//! One run's whole-page snapshot texts that may become their tabs' baselines when it ends.
//!
//! During the run a text is only pending: nothing compares against it, not even a later delta
//! of the same run, which reads the stored baseline instead. When the run ends its host settles
//! them ([`PendingBaselines::settle`]): if the run ended ok, each tab's last text whose returned
//! string the caller was given (in the run's value or its console) becomes that tab's baseline;
//! every other text is dropped. So each case errs the safe way: the next delta compares against
//! older text the caller does hold, or comes back whole.

use std::mem;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use browseros_core::TargetId;

use super::{Baseline, SnapshotBaselines, SnapshotForm};

/// At most this many pending texts per tab in one run; a run that snapshots one tab more often
/// keeps its latest. A text dropped here might have been the one the caller was given, so a tab
/// that dropped one and kept none it gave loses its stored baseline: the bound costs at most one
/// full snapshot, never a delta against text the caller has moved past. 16 of the default
/// 32,000-character texts is half a megabyte.
const PENDING_PER_TAB: usize = 16;

/// Raw bytes charged for one pending text beyond its own strings.
const PENDING_ENTRY_OVERHEAD: usize = 96;

/// At most this many bytes of pending texts per run (`NEO_SNAPSHOT_PENDING_RUN_BYTES`; `0`
/// disables the per-run bound). Past it the oldest pending text is dropped and its tab's next
/// delta returns the whole page.
const DEFAULT_PENDING_RUN_BYTES: usize = 4 * 1024 * 1024;

/// At most this many bytes of pending texts across all runs in the process
/// (`NEO_SNAPSHOT_PENDING_GLOBAL_BYTES`; `0` disables the process-wide bound).
const DEFAULT_PENDING_GLOBAL_BYTES: usize = 16 * 1024 * 1024;

fn configured_pending_run_bytes() -> usize {
    static VALUE: OnceLock<usize> = OnceLock::new();
    *VALUE.get_or_init(|| {
        parse_env_bytes("NEO_SNAPSHOT_PENDING_RUN_BYTES", DEFAULT_PENDING_RUN_BYTES)
    })
}

fn configured_pending_global_bytes() -> usize {
    static VALUE: OnceLock<usize> = OnceLock::new();
    *VALUE.get_or_init(|| {
        parse_env_bytes(
            "NEO_SNAPSHOT_PENDING_GLOBAL_BYTES",
            DEFAULT_PENDING_GLOBAL_BYTES,
        )
    })
}

fn parse_env_bytes(name: &str, default: usize) -> usize {
    let Ok(raw) = std::env::var(name) else {
        return default;
    };
    let trimmed = raw.trim().to_ascii_lowercase();
    let parsed = [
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
                .map(|value| (value, multiplier))
        })
    })
    .and_then(|(value, multiplier)| value.checked_mul(multiplier));
    match parsed {
        Some(value) => value,
        None => {
            let _ = name;
            default
        }
    }
}

/// The process-wide reservation of pending baseline bytes, shared by every run's default
/// `PendingBaselines`.
#[derive(Debug)]
struct GlobalPending {
    used: AtomicUsize,
    limit: usize,
}

impl GlobalPending {
    fn new(limit: usize) -> Self {
        Self {
            used: AtomicUsize::new(0),
            limit,
        }
    }

    fn used(&self) -> usize {
        self.used.load(Ordering::Relaxed)
    }

    fn try_reserve(&self, bytes: usize) -> bool {
        if self.limit == 0 {
            self.used.fetch_add(bytes, Ordering::Relaxed);
            return true;
        }
        let mut current = self.used.load(Ordering::Relaxed);
        loop {
            let Some(next) = current.checked_add(bytes) else {
                return false;
            };
            if next > self.limit {
                return false;
            }
            match self.used.compare_exchange_weak(
                current,
                next,
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(_) => return true,
                Err(observed) => current = observed,
            }
        }
    }

    fn release(&self, bytes: usize) {
        if bytes > 0 {
            let _ = self
                .used
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
                    used.checked_sub(bytes)
                });
        }
    }
}

fn shared_global() -> Arc<GlobalPending> {
    static SHARED: OnceLock<Arc<GlobalPending>> = OnceLock::new();
    Arc::clone(
        SHARED.get_or_init(|| Arc::new(GlobalPending::new(configured_pending_global_bytes()))),
    )
}

/// One run's pending texts, in the order the run took them. Owned by the run's `RunState`, so
/// whatever the host does not settle goes with the run. Per-run and process-wide byte budgets
/// evict the oldest pending texts first; each evicted tab's stored baseline is forgotten when
/// the run settles, so its next delta comes back whole.
#[derive(Debug)]
pub(crate) struct PendingBaselines {
    inner: Mutex<Inner>,
    /// Where a settled text goes: the `Playwright` facade's store, set by the first op that
    /// records a text.
    store: OnceLock<Arc<SnapshotBaselines>>,
    max_run_bytes: usize,
    global: Arc<GlobalPending>,
    dropped: AtomicU64,
}

impl Default for PendingBaselines {
    fn default() -> Self {
        Self {
            inner: Mutex::new(Inner::default()),
            store: OnceLock::new(),
            max_run_bytes: configured_pending_run_bytes(),
            global: shared_global(),
            dropped: AtomicU64::new(0),
        }
    }
}

impl Drop for PendingBaselines {
    fn drop(&mut self) {
        // A host that drops un-settled state releases its share of the process budget.
        let bytes = {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            mem::replace(&mut inner.bytes_used, 0)
        };
        self.global.release(bytes);
    }
}

#[derive(Debug, Default)]
struct Inner {
    pending: Vec<Pending>,
    /// The tabs that dropped a pending text to stay in bound, each with that text's document.
    evicted: Vec<(TargetId, u32)>,
    /// Charged bytes of `pending`, including per-entry overhead.
    bytes_used: usize,
}

#[derive(Debug)]
struct Pending {
    tab: TargetId,
    /// The tab's document generation the snapshot read before its tree.
    document: u32,
    /// The full v1 text: what becomes the baseline.
    text: String,
    /// How the prelude rendered `text`.
    form: SnapshotForm,
    /// What the call returned when it was not `text` itself: a delta call's delta.
    returned: Option<String>,
    /// Charged bytes: both strings plus overhead.
    bytes: usize,
}

impl PendingBaselines {
    /// A run with explicit per-run and process-wide byte limits, for tests; `0` disables a cap.
    #[cfg(test)]
    pub(crate) fn with_limits(max_run_bytes: usize, global_bytes: usize) -> Self {
        Self {
            inner: Mutex::new(Inner::default()),
            store: OnceLock::new(),
            max_run_bytes,
            global: Arc::new(GlobalPending::new(global_bytes)),
            dropped: AtomicU64::new(0),
        }
    }

    /// Charged bytes of this run's pending texts.
    pub(crate) fn retained_bytes(&self) -> usize {
        self.lock().bytes_used
    }

    /// Pending texts this run currently holds.
    pub(crate) fn retained_count(&self) -> usize {
        self.lock().pending.len()
    }

    /// Texts dropped by the count or byte bounds since this run started.
    pub(crate) fn dropped_total(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    fn evict_oldest(
        &self,
        pending: &mut Vec<Pending>,
        evicted: &mut Vec<(TargetId, u32)>,
        bytes_used: &mut usize,
        index: usize,
    ) {
        let dropped = pending.remove(index);
        *bytes_used = bytes_used.saturating_sub(dropped.bytes);
        self.global.release(dropped.bytes);
        evicted.retain(|(evicted_tab, _)| *evicted_tab != dropped.tab);
        evicted.push((dropped.tab, dropped.document));
        self.dropped.fetch_add(1, Ordering::Relaxed);
    }

    /// Records one whole-page snapshot of `tab` taken by this run: its full text in `form`, and
    /// what the call returned when that was not the text itself.
    pub(crate) fn record(
        &self,
        store: &Arc<SnapshotBaselines>,
        tab: TargetId,
        document: u32,
        text: String,
        form: SnapshotForm,
        returned: Option<String>,
    ) {
        let _ = self.store.set(Arc::clone(store));
        let bytes = text
            .len()
            .saturating_add(returned.as_ref().map_or(0, String::len))
            .saturating_add(PENDING_ENTRY_OVERHEAD);
        let mut inner = self.lock();
        let Inner {
            pending,
            evicted,
            bytes_used,
        } = &mut *inner;
        while pending.iter().filter(|entry| entry.tab == tab).count() >= PENDING_PER_TAB {
            let Some(oldest) = pending.iter().position(|entry| entry.tab == tab) else {
                break;
            };
            self.evict_oldest(pending, evicted, bytes_used, oldest);
        }
        loop {
            if self.max_run_bytes > 0 && bytes_used.saturating_add(bytes) > self.max_run_bytes {
                if pending.is_empty() {
                    break;
                }
                self.evict_oldest(pending, evicted, bytes_used, 0);
                continue;
            }
            if self.global.limit > 0 && self.global.used().saturating_add(bytes) > self.global.limit
            {
                if pending.is_empty() {
                    break;
                }
                self.evict_oldest(pending, evicted, bytes_used, 0);
                continue;
            }
            if self.global.try_reserve(bytes) {
                *bytes_used = bytes_used.saturating_add(bytes);
                pending.push(Pending {
                    tab,
                    document,
                    text,
                    form,
                    returned,
                    bytes,
                });
                return;
            }
            if pending.is_empty() {
                break;
            }
            self.evict_oldest(pending, evicted, bytes_used, 0);
        }
        // Nothing made room: the incoming text is dropped, and the tab's stored baseline is
        // forgotten at settle so its next delta returns the whole page.
        evicted.retain(|(evicted_tab, _)| *evicted_tab != tab);
        evicted.push((tab, document));
        self.dropped.fetch_add(1, Ordering::Relaxed);
    }

    /// Ends the run's pending texts. With `ended_ok`, each tab's last text whose returned string
    /// `given` finds in the reply is committed; everything else is dropped. Takes them, so a
    /// host that runs several scripts on one state settles each run's own.
    pub(crate) fn settle(&self, ended_ok: bool, given: &dyn Fn(&str) -> bool) {
        let (pending, evicted, released) = {
            let mut inner = self.lock();
            let Inner {
                pending,
                evicted,
                bytes_used,
            } = mem::take(&mut *inner);
            (pending, evicted, bytes_used)
        };
        self.global.release(released);
        let Some(store) = self.store.get() else {
            return;
        };
        if !ended_ok {
            return;
        }
        let mut committed: Vec<TargetId> = Vec::new();
        for entry in pending.into_iter().rev() {
            if committed.contains(&entry.tab) {
                continue;
            }
            if given(entry.returned.as_deref().unwrap_or(&entry.text)) {
                let baseline = Baseline {
                    text: entry.text,
                    form: entry.form,
                };
                store.commit(&entry.tab, entry.document, baseline);
                committed.push(entry.tab);
            }
        }
        for (tab, document) in evicted {
            if !committed.contains(&tab) {
                store.forget(&tab, document);
            }
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use browseros_core::TargetId;

    use super::{PENDING_PER_TAB, PendingBaselines};
    use crate::snapshot::{SnapshotBaselines, SnapshotForm, TextForm};

    /// The form of a default snapshot that kept its text.
    const KEPT: SnapshotForm = SnapshotForm {
        text: TextForm::Kept,
        urls: false,
        max_tokens: 8000.0,
        inert: false,
    };

    fn tab(id: &str) -> TargetId {
        TargetId(id.to_owned())
    }

    fn stored(store: &SnapshotBaselines, id: &str) -> Option<String> {
        store
            .stored(&tab(id), store.generation(&tab(id)))
            .map(|baseline| baseline.text)
    }

    /// One whole-page snapshot a test run takes.
    struct Taken<'a> {
        tab: &'a str,
        /// The full v1 text.
        text: &'a str,
        /// What the call returned, when not the text itself.
        returned: Option<&'a str>,
    }

    fn full<'a>(tab: &'a str, text: &'a str) -> Taken<'a> {
        Taken {
            tab,
            text,
            returned: None,
        }
    }

    /// One run on `store` that takes `taken` and hands the caller `reply`.
    fn run(store: &Arc<SnapshotBaselines>, taken: &[Taken<'_>], ended_ok: bool, reply: &str) {
        let pending = PendingBaselines::default();
        for snapshot in taken {
            let document = store.generation(&tab(snapshot.tab));
            pending.record(
                store,
                tab(snapshot.tab),
                document,
                snapshot.text.to_owned(),
                KEPT,
                snapshot.returned.map(str::to_owned),
            );
        }
        pending.settle(ended_ok, &|returned: &str| reply.contains(returned));
    }

    #[test]
    fn tests_that_a_text_the_caller_was_given_becomes_the_baseline() {
        let store = Arc::new(SnapshotBaselines::default());
        run(&store, &[full("A", "page one")], true, "\"page one\"");
        assert_eq!(stored(&store, "A").as_deref(), Some("page one"));
        // A delta call: its delta is what the caller got, its full text what is stored.
        let delta = Taken {
            tab: "A",
            text: "page two",
            returned: Some("+ two"),
        };
        run(&store, &[delta], true, "[\"+ two\"]");
        assert_eq!(stored(&store, "A").as_deref(), Some("page two"));
    }

    #[test]
    fn tests_that_a_failed_run_or_a_text_the_caller_never_got_is_dropped() {
        let store = Arc::new(SnapshotBaselines::default());
        run(&store, &[full("A", "seen")], true, "seen");
        run(&store, &[full("A", "thrown")], false, "thrown");
        assert_eq!(
            stored(&store, "A").as_deref(),
            Some("seen"),
            "the run failed"
        );
        run(&store, &[full("A", "inspected")], true, "9");
        assert_eq!(
            stored(&store, "A").as_deref(),
            Some("seen"),
            "only its length came back"
        );
        run(&store, &[full("A", "a long page")], true, "a long");
        assert_eq!(
            stored(&store, "A").as_deref(),
            Some("seen"),
            "a slice is not the text"
        );
        let delta = Taken {
            tab: "A",
            text: "x",
            returned: Some("+ x"),
        };
        run(&store, &[delta], true, "x");
        assert_eq!(
            stored(&store, "A").as_deref(),
            Some("seen"),
            "a delta call's own string is what must come back"
        );
    }

    #[test]
    fn tests_that_the_last_text_given_per_tab_wins() {
        let store = Arc::new(SnapshotBaselines::default());
        let taken = [
            full("A", "a1"),
            full("B", "b1"),
            full("A", "a2"),
            full("A", "a3"),
        ];
        run(&store, &taken, true, "a1 a2 b1");
        assert_eq!(
            stored(&store, "A").as_deref(),
            Some("a2"),
            "a3 was not given"
        );
        assert_eq!(stored(&store, "B").as_deref(), Some("b1"));
    }

    #[test]
    fn tests_that_the_committed_baseline_keeps_the_form_its_text_was_recorded_in() {
        let store = Arc::new(SnapshotBaselines::default());
        let never = SnapshotForm {
            text: TextForm::Never,
            ..KEPT
        };
        for form in [never, KEPT] {
            let pending = PendingBaselines::default();
            let document = store.generation(&tab("A"));
            pending.record(&store, tab("A"), document, "page".to_owned(), form, None);
            pending.settle(true, &|returned: &str| returned == "page");
            let stored = store.stored(&tab("A"), document);
            assert_eq!(stored.map(|baseline| baseline.form), Some(form));
        }
    }

    #[test]
    fn tests_that_a_document_change_during_the_run_drops_its_pending_text() {
        let store = Arc::new(SnapshotBaselines::default());
        let pending = PendingBaselines::default();
        let document = store.generation(&tab("A"));
        pending.record(
            &store,
            tab("A"),
            document,
            "old page".to_owned(),
            KEPT,
            None,
        );
        store.document_changed(&tab("A"));
        pending.settle(true, &|_: &str| true);
        assert_eq!(stored(&store, "A"), None);
    }

    #[test]
    fn tests_that_a_tab_past_the_bound_never_keeps_a_baseline_older_than_what_it_gave() {
        let store = Arc::new(SnapshotBaselines::default());
        run(&store, &[full("A", "older")], true, "older");
        let texts: Vec<String> = (0..=PENDING_PER_TAB).map(|n| format!("text {n}")).collect();
        let taken: Vec<Taken<'_>> = texts.iter().map(|text| full("A", text)).collect();
        // Only the first, which the bound dropped, was given: "older" must not stay.
        run(&store, &taken, true, "text 0 ");
        assert_eq!(stored(&store, "A"), None);
        // A later text that was given still wins.
        run(&store, &[full("A", "older")], true, "older");
        run(&store, &taken, true, "text 16");
        assert_eq!(stored(&store, "A").as_deref(), Some("text 16"));
    }

    /// The per-run byte budget evicts this run's oldest pending text and charges every text's
    /// strings plus overhead; the reservation is released when the run settles.
    #[test]
    fn tests_that_pending_texts_evict_oldest_within_the_run_budget() {
        let store = Arc::new(SnapshotBaselines::default());
        let pending = PendingBaselines::with_limits(400, 0);
        let a = store.generation(&tab("A"));
        pending.record(&store, tab("A"), a, "a".repeat(100), KEPT, None);
        assert_eq!(pending.retained_bytes(), 196);
        let b = store.generation(&tab("B"));
        pending.record(&store, tab("B"), b, "b".repeat(100), KEPT, None);
        assert_eq!(pending.retained_count(), 2);
        // A third 196-byte entry would pass 400, so the oldest (A) goes first.
        pending.record(&store, tab("A"), a, "a".repeat(100), KEPT, None);
        assert_eq!(pending.dropped_total(), 1);
        assert_eq!(pending.retained_count(), 2);
        assert!(pending.retained_bytes() <= 400);
        let order: Vec<String> = pending
            .lock()
            .pending
            .iter()
            .map(|entry| entry.tab.0.clone())
            .collect();
        assert_eq!(order, ["B", "A"]);
        assert_eq!(pending.global.used(), 392);
        pending.settle(false, &|_| false);
        assert_eq!(pending.retained_bytes(), 0);
        assert_eq!(
            pending.global.used(),
            0,
            "settling releases the reservation"
        );
    }

    /// The process-wide budget is shared by the pending texts of every run: a run evicts its own
    /// oldest entries first, and a text too large for the budget is dropped and marked evicted.
    #[test]
    fn tests_that_the_global_pending_budget_evicts_and_counts_drops() {
        let store = Arc::new(SnapshotBaselines::default());
        let pending = PendingBaselines::with_limits(0, 400);
        let a = store.generation(&tab("A"));
        pending.record(&store, tab("A"), a, "a".repeat(100), KEPT, None);
        let b = store.generation(&tab("B"));
        pending.record(&store, tab("B"), b, "b".repeat(100), KEPT, None);
        assert_eq!(pending.global.used(), 392);
        let c = store.generation(&tab("C"));
        pending.record(&store, tab("C"), c, "c".repeat(100), KEPT, None);
        assert_eq!(pending.dropped_total(), 1);
        assert_eq!(pending.retained_count(), 2);
        assert!(pending.global.used() <= 400);
        let order: Vec<String> = pending
            .lock()
            .pending
            .iter()
            .map(|entry| entry.tab.0.clone())
            .collect();
        assert_eq!(order, ["B", "C"]);
        pending.settle(true, &|_| true);
        assert_eq!(pending.global.used(), 0);
        assert_eq!(stored(&store, "B"), Some("b".repeat(100)));
        assert_eq!(stored(&store, "C"), Some("c".repeat(100)));

        let tiny = PendingBaselines::with_limits(100, 0);
        let a = store.generation(&tab("A"));
        tiny.record(&store, tab("A"), a, "x".repeat(50), KEPT, None);
        assert_eq!(
            tiny.retained_count(),
            0,
            "an entry over the budget is not kept"
        );
        assert_eq!(tiny.dropped_total(), 1);
        assert_eq!(tiny.global.used(), 0);
    }

    /// Dropping a run's state without settling returns its share of the process budget.
    #[test]
    fn tests_that_dropping_uns_tled_state_releases_its_global_share() {
        let store = Arc::new(SnapshotBaselines::default());
        let pending = PendingBaselines::with_limits(0, 0);
        let a = store.generation(&tab("A"));
        pending.record(&store, tab("A"), a, "held".into(), KEPT, None);
        let global = Arc::clone(&pending.global);
        assert!(global.used() > 0);
        drop(pending);
        assert_eq!(global.used(), 0);
    }
}
