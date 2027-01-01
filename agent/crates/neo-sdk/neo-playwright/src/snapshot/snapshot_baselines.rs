//! The last whole-page v1 snapshot text each tab's caller was given: what
//! `ariaSnapshot({ delta: true })` diffs against.
//!
//! ```text
//!  page.ariaSnapshot      reads the tab's document generation, then the tree
//!                           → { json, partial, document: <generation> }
//!  prelude                renders the v1 text
//!  page.snapshotBaseline  delta only: the STORED text of that tab and document, never a pending one
//!  page.snapshotPending   the text and the string the call returned, pending on the run's state
//!  run service, run end   ok, and the returned string is in the reply → commit the last such text
//!                         (only while <generation> is still the tab's); otherwise drop them all
//!  watcher                the main frame commits a new document → a new generation, no text
//!                         the tab closes → its entry goes; events were lost → every text goes
//! ```
//!
//! It lives here, on the host, because every `run` is a fresh JS realm, and not in the page's
//! isolated world because the stitched text holds cross-site frames' text, which that frame's
//! world must never hold. The prelude renders and diffs; Rust keeps the text and decides when it
//! stops naming the tab's document. A text is stored only once the run that took it ended with
//! the text in the caller's hands (`PendingBaselines`), so a delta is only ever relative to text
//! the caller holds: a run that threw, or that only inspected the snapshot in code, leaves the
//! older baseline in place.
//!
//! Each text is kept with its form ([`SnapshotForm`]), as the prelude rendered the string the
//! caller was given, so a later delta can render the new snapshot the way the caller's copy was.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use browseros_core::TargetId;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// The longest text kept for one tab, in UTF-8 bytes. The v1 text is cut at `maxTokens` (8,000
/// by default: 32,000 characters), so an ordinary snapshot is far below it; a longer one is not
/// kept, and the tab keeps the baseline it had. It is the run result's own cap (neo-server's
/// `Defaults::MAX_RESULT_BYTES`): a longer text could not reach the caller as a run's value
/// anyway.
pub(crate) const MAX_BASELINE_BYTES: usize = 256 * 1024;

/// All tabs' baselines together stay within this many UTF-8 bytes by default
/// (`NEO_SNAPSHOT_BASELINE_BYTES`; `0` disables the global budget). Past it, the
/// least-recently-used tab's baseline is evicted, so its next delta returns the whole page.
const DEFAULT_BASELINE_BUDGET_BYTES: usize = 64 * 1024 * 1024;

fn configured_baseline_budget() -> usize {
    static VALUE: OnceLock<usize> = OnceLock::new();
    *VALUE.get_or_init(|| {
        parse_env_bytes(
            "NEO_SNAPSHOT_BASELINE_BYTES",
            DEFAULT_BASELINE_BUDGET_BYTES,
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

/// How a whole page's v1 text was rendered (`prelude/snapshot-v1.ts`), kept beside it as its
/// baseline's form. A delta takes every option it does not pass from this form and renders the
/// new snapshot exactly so, because two texts rendered differently differ on lines that did not
/// change: the page's text, every link's url, the cut.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SnapshotForm {
    /// How the page's text was decided, and what that came to.
    pub(crate) text: TextForm,
    /// `urls`, as the call resolved it.
    pub(crate) urls: bool,
    /// `maxTokens`, as the call resolved it: the cap the text was cut at.
    pub(crate) max_tokens: f64,
    /// Whether the caller requested browser-inert content in the default format.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(optional, as = "Option<bool>")]
    pub(crate) inert: bool,
}

/// The one conversion between the store's form and the renderer's (`neo_snapshot::Form`), both
/// ways. The store keeps this type, which the prelude's path still sends through
/// `page.snapshotPending` until piece 8; Rust's text path records the form `render` lent, and
/// reads a stored form back to render a delta in it. The two must carry the same four facts, so
/// they meet only here.
impl SnapshotForm {
    /// The form `render` printed a text in, as the store keeps it.
    pub(crate) fn of(form: neo_snapshot::Form) -> Self {
        Self {
            text: match form.text {
                neo_snapshot::TextForm::Kept => TextForm::Kept,
                neo_snapshot::TextForm::LeftOut => TextForm::LeftOut,
                neo_snapshot::TextForm::Always => TextForm::Always,
                neo_snapshot::TextForm::Never => TextForm::Never,
            },
            urls: form.urls,
            max_tokens: form.max_tokens.tokens(),
            inert: form.inert,
        }
    }

    /// The stored form as `render` takes it, or `None` for a cap no call can pass (not finite,
    /// or not above zero): only a broken producer could have stored one.
    pub(crate) fn form(self) -> Option<neo_snapshot::Form> {
        Some(neo_snapshot::Form {
            text: match self.text {
                TextForm::Kept => neo_snapshot::TextForm::Kept,
                TextForm::LeftOut => neo_snapshot::TextForm::LeftOut,
                TextForm::Always => neo_snapshot::TextForm::Always,
                TextForm::Never => neo_snapshot::TextForm::Never,
            },
            urls: self.urls,
            max_tokens: neo_snapshot::MaxTokens::new(self.max_tokens)?,
            inert: self.inert,
        })
    }
}

/// The `text` option of the call that rendered a text, and, when the call left it out, what the
/// length rule decided.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub(crate) enum TextForm {
    /// `text` left out, and the page short enough that its text was kept.
    Kept,
    /// `text` left out, and the page's text left out under the notice line.
    LeftOut,
    /// `text: true`.
    Always,
    /// `text: false`.
    Never,
}

/// A tab's stored baseline: the text its caller was given, and the form of that text.
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
#[ts(rename = "SnapshotBaseline")]
pub(crate) struct Baseline {
    /// The whole page's v1 text, after the notice and the cap.
    pub(crate) text: String,
    /// How `text` was rendered.
    pub(crate) form: SnapshotForm,
}

impl Baseline {
    /// The stored text as a delta compares with it (`neo_snapshot::Earlier::Text`), through the
    /// form's one conversion; `None` for a form no call can have printed.
    pub(crate) fn printed(self) -> Option<neo_snapshot::Baseline> {
        Some(neo_snapshot::Baseline {
            form: self.form.form()?,
            text: self.text,
        })
    }
}

/// Every tab's baseline, by the tab's target (a tab's main frame keeps its target's id across
/// navigations). Shared by the `Playwright` facade, whose ops read the generation and the
/// stored text, the runs' pending baselines, which commit to it, and the target watcher, which
/// moves the generation on. The lock is held only to read or change one entry, never across an
/// await.
///
/// What is stored is at most one text per open tab, each at most [`MAX_BASELINE_BYTES`], and
/// all of them together at most the configured global budget; past it the least-recently-used
/// tab's baseline is evicted (its next delta comes back whole). An entry goes when its tab closes.
#[derive(Debug)]
pub(crate) struct SnapshotBaselines {
    inner: Mutex<Baselines>,
    budget: usize,
    evicted: AtomicU64,
}

impl Default for SnapshotBaselines {
    fn default() -> Self {
        Self::with_budget(configured_baseline_budget())
    }
}

#[derive(Debug, Default)]
struct Baselines {
    tabs: HashMap<TargetId, TabBaseline>,
    /// The last generation handed out. Generations only grow, so a token read before a change
    /// never equals one read after it.
    last: u32,
    /// The generation every tab is at least at: raised when the watcher lost events, which may
    /// have hidden any tab's commit.
    floor: u32,
    /// UTF-8 bytes of every stored baseline's text.
    total_bytes: usize,
    /// Monotonic access counter for least-recently-used eviction.
    clock: u64,
}

#[derive(Debug, Default)]
struct TabBaseline {
    /// The tab's main document, as counted here: a fresh generation when the entry is made,
    /// and another at each commit seen.
    generation: u32,
    /// The last text of that document the tab's caller was given, with its form.
    baseline: Option<Baseline>,
    /// Last read or commit; lower values are evicted first.
    last_used: u64,
}

impl SnapshotBaselines {
    /// A store with an explicit global byte budget (`0` disables the global cap).
    pub(crate) fn with_budget(budget: usize) -> Self {
        Self {
            inner: Mutex::new(Baselines::default()),
            budget,
            evicted: AtomicU64::new(0),
        }
    }

    /// Bytes of baseline text currently stored across all tabs.
    #[must_use]
    pub(crate) fn retained_bytes(&self) -> usize {
        self.lock().total_bytes
    }

    /// Tabs whose baseline is currently stored.
    #[must_use]
    pub(crate) fn retained_count(&self) -> usize {
        self.lock()
            .tabs
            .values()
            .filter(|entry| entry.baseline.is_some())
            .count()
    }

    /// Baselines evicted by the global byte budget since this store was made.
    #[must_use]
    pub(crate) fn evicted_total(&self) -> u64 {
        self.evicted.load(Ordering::Relaxed)
    }

    /// The tab's current document generation, for a snapshot to read before its tree. Makes the
    /// tab's entry on first use, with a generation of its own: a commit needs that entry, so a
    /// tab that closed (its entry removed) never takes a baseline again.
    pub(crate) fn generation(&self, tab: &TargetId) -> u32 {
        let mut inner = self.lock();
        if !inner.tabs.contains_key(tab) {
            let generation = inner.next();
            inner.tabs.insert(
                tab.clone(),
                TabBaseline {
                    generation,
                    baseline: None,
                    last_used: 0,
                },
            );
        }
        inner.current(tab)
    }

    /// The tab's stored baseline, if it is of the document generation `document` names.
    pub(crate) fn stored(&self, tab: &TargetId, document: u32) -> Option<Baseline> {
        let mut inner = self.lock();
        if inner.current(tab) != document {
            return None;
        }
        let clock = inner.tick();
        let entry = inner.tabs.get_mut(tab)?;
        let baseline = entry.baseline.clone()?;
        entry.last_used = clock;
        Some(baseline)
    }

    /// Whether [`SnapshotBaselines::stored`] would answer a text, without copying it.
    pub(crate) fn has_stored(&self, tab: &TargetId, document: u32) -> bool {
        let mut inner = self.lock();
        if inner.current(tab) != document {
            return false;
        }
        let clock = inner.tick();
        match inner.tabs.get_mut(tab) {
            Some(entry) if entry.baseline.is_some() => {
                entry.last_used = clock;
                true
            }
            _ => false,
        }
    }

    /// `baseline` becomes the tab's: its run ended with its text in the caller's hands. Kept
    /// only while the tab is still on the document `document` names, and only up to
    /// [`MAX_BASELINE_BYTES`] of text; otherwise the tab keeps what it had, which the caller also
    /// holds.
    pub(crate) fn commit(&self, tab: &TargetId, document: u32, baseline: Baseline) {
        let mut inner = self.lock();
        let new_bytes = baseline.text.len();
        if inner.current(tab) != document
            || new_bytes > MAX_BASELINE_BYTES
            || (self.budget > 0 && new_bytes > self.budget)
            || !inner.tabs.contains_key(tab)
        {
            return;
        }
        let clock = inner.tick();
        let old_bytes = inner
            .tabs
            .get(tab)
            .and_then(|entry| entry.baseline.as_ref())
            .map_or(0, |baseline| baseline.text.len());
        let mut victims = 0u64;
        if self.budget > 0 {
            let mut needed = inner
                .total_bytes
                .saturating_sub(old_bytes)
                .saturating_add(new_bytes);
            if needed > self.budget {
                let mut others: Vec<(u64, TargetId)> = inner
                    .tabs
                    .iter()
                    .filter(|(id, entry)| *id != tab && entry.baseline.is_some())
                    .map(|(id, entry)| (entry.last_used, id.clone()))
                    .collect();
                others.sort_by_key(|(used, _)| *used);
                for (_, victim) in others {
                    if needed <= self.budget {
                        break;
                    }
                    let removed = inner
                        .tabs
                        .get_mut(&victim)
                        .and_then(|entry| entry.baseline.take())
                        .map_or(0, |baseline| baseline.text.len());
                    if removed > 0 {
                        inner.total_bytes = inner.total_bytes.saturating_sub(removed);
                        needed = needed.saturating_sub(removed);
                        victims += 1;
                    }
                }
            }
        }
        let mut previous_bytes = 0;
        if let Some(entry) = inner.tabs.get_mut(tab) {
            let previous = entry.baseline.replace(baseline);
            previous_bytes = previous.map_or(0, |previous| previous.text.len());
            entry.last_used = clock;
        }
        inner.total_bytes = inner
            .total_bytes
            .saturating_sub(previous_bytes)
            .saturating_add(new_bytes);
        if victims > 0 {
            self.evicted.fetch_add(victims, Ordering::Relaxed);
        }
    }

    /// The tab's caller may hold a newer text than the stored one, which the run could not keep
    /// (`PendingBaselines` dropped it to stay in bound): no baseline is safe to compare against,
    /// so the next delta comes back whole. Only while the tab is on the document `document`
    /// names; a newer document has no baseline anyway.
    pub(crate) fn forget(&self, tab: &TargetId, document: u32) {
        let mut inner = self.lock();
        if inner.current(tab) != document {
            return;
        }
        let removed = inner
            .tabs
            .get_mut(tab)
            .and_then(|entry| entry.baseline.take())
            .map_or(0, |previous| previous.text.len());
        inner.total_bytes = inner.total_bytes.saturating_sub(removed);
    }

    /// The tab's main frame committed a new document: its baseline names a document the agent
    /// can no longer act on, so its next delta starts over, and a pending text of the old one is
    /// not committed.
    pub(crate) fn document_changed(&self, tab: &TargetId) {
        let mut inner = self.lock();
        let generation = inner.next();
        let removed = {
            let entry = inner.tabs.entry(tab.clone()).or_default();
            entry.generation = generation;
            entry
                .baseline
                .take()
                .map_or(0, |previous| previous.text.len())
        };
        inner.total_bytes = inner.total_bytes.saturating_sub(removed);
    }

    /// The tab closed.
    pub(crate) fn tab_closed(&self, tab: &TargetId) {
        let mut inner = self.lock();
        if let Some(entry) = inner.tabs.remove(tab)
            && let Some(previous) = entry.baseline
        {
            inner.total_bytes = inner.total_bytes.saturating_sub(previous.text.len());
        }
    }

    /// The watcher lost events, so a commit or a close may have gone unseen: no baseline is
    /// trusted to still name its tab's document, nor any generation read before now.
    pub(crate) fn events_lost(&self) {
        let mut inner = self.lock();
        inner.floor = inner.next();
        let removed: usize = inner
            .tabs
            .values_mut()
            .filter_map(|entry| entry.baseline.take())
            .map(|previous| previous.text.len())
            .sum();
        inner.total_bytes = inner.total_bytes.saturating_sub(removed);
    }

    fn lock(&self) -> MutexGuard<'_, Baselines> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Baselines {
    fn current(&self, tab: &TargetId) -> u32 {
        let own = self.tabs.get(tab).map_or(0, |entry| entry.generation);
        own.max(self.floor)
    }

    /// A generation no one has read yet. Four billion commits wrap it, after which a token from
    /// before the wrap could match again; a process does not live that long.
    fn next(&mut self) -> u32 {
        self.last = self.last.wrapping_add(1);
        self.last
    }

    fn tick(&mut self) -> u64 {
        self.clock = self.clock.wrapping_add(1);
        self.clock
    }
}

#[cfg(test)]
mod tests {
    use browseros_core::TargetId;

    use super::{Baseline, MAX_BASELINE_BYTES, SnapshotBaselines, SnapshotForm, TextForm};

    fn tab(id: &str) -> TargetId {
        TargetId(id.to_owned())
    }

    /// The form of a default snapshot that kept its text.
    const KEPT: SnapshotForm = SnapshotForm {
        text: TextForm::Kept,
        urls: false,
        max_tokens: 8000.0,
        inert: false,
    };

    /// `text`, rendered as a default snapshot that kept its text.
    fn text_form(text: &str) -> Baseline {
        Baseline {
            text: text.to_owned(),
            form: KEPT,
        }
    }

    /// A snapshot of `id` whose run ended with its text given to the caller.
    fn given(baselines: &SnapshotBaselines, id: &str, text: &str) {
        let read = baselines.generation(&tab(id));
        baselines.commit(&tab(id), read, text_form(text));
    }

    /// The stored text alone.
    fn stored(baselines: &SnapshotBaselines, id: &str) -> Option<String> {
        baselines
            .stored(&tab(id), baselines.generation(&tab(id)))
            .map(|baseline| baseline.text)
    }

    #[test]
    fn tests_that_a_committed_text_is_the_tab_s_baseline_until_the_next() {
        let baselines = SnapshotBaselines::default();
        assert_eq!(stored(&baselines, "A"), None);
        given(&baselines, "A", "one");
        assert_eq!(stored(&baselines, "A").as_deref(), Some("one"));
        assert!(baselines.has_stored(&tab("A"), baselines.generation(&tab("A"))));
        given(&baselines, "A", "two");
        assert_eq!(stored(&baselines, "A").as_deref(), Some("two"));
    }

    #[test]
    fn tests_that_two_tabs_keep_their_own_baselines() {
        let baselines = SnapshotBaselines::default();
        given(&baselines, "A", "a");
        assert_eq!(stored(&baselines, "B"), None);
        given(&baselines, "B", "b");
        assert_eq!(stored(&baselines, "A").as_deref(), Some("a"));
        assert_eq!(stored(&baselines, "B").as_deref(), Some("b"));
    }

    #[test]
    fn tests_that_a_new_document_or_a_close_leaves_the_other_tabs() {
        let baselines = SnapshotBaselines::default();
        given(&baselines, "A", "a");
        given(&baselines, "B", "b");
        given(&baselines, "C", "c");
        baselines.document_changed(&tab("A"));
        baselines.tab_closed(&tab("C"));
        assert_eq!(stored(&baselines, "A"), None);
        assert_eq!(stored(&baselines, "C"), None);
        assert_eq!(stored(&baselines, "B").as_deref(), Some("b"));
        baselines.events_lost();
        assert_eq!(stored(&baselines, "B"), None);
    }

    #[test]
    fn tests_that_a_text_of_a_document_gone_since_its_read_is_not_committed() {
        let baselines = SnapshotBaselines::default();
        given(&baselines, "A", "first");
        let read = baselines.generation(&tab("A"));
        assert_eq!(baselines.stored(&tab("A"), read), Some(text_form("first")));
        // The tree read happens, then the main frame commits before the run ends.
        baselines.document_changed(&tab("A"));
        baselines.commit(&tab("A"), read, text_form("old page"));
        assert_eq!(stored(&baselines, "A"), None, "the new document has none");
        assert_eq!(
            baselines.stored(&tab("A"), read),
            None,
            "nor does the old generation answer"
        );
        // The same after lost events, on a tab that never committed before.
        let read = baselines.generation(&tab("B"));
        baselines.events_lost();
        baselines.commit(&tab("B"), read, text_form("b"));
        assert_eq!(stored(&baselines, "B"), None);
    }

    #[test]
    fn tests_that_a_closed_tab_takes_no_baseline_from_a_run_that_ends_after() {
        let baselines = SnapshotBaselines::default();
        let read = baselines.generation(&tab("A"));
        baselines.tab_closed(&tab("A"));
        baselines.commit(&tab("A"), read, text_form("of a closed tab"));
        assert_eq!(baselines.lock().tabs.len(), 0, "no entry was made again");
    }

    #[test]
    fn tests_that_forgetting_drops_only_the_named_document_s_text() {
        let baselines = SnapshotBaselines::default();
        given(&baselines, "A", "a");
        let read = baselines.generation(&tab("A"));
        baselines.forget(&tab("A"), read.wrapping_sub(1));
        assert_eq!(stored(&baselines, "A").as_deref(), Some("a"));
        baselines.forget(&tab("A"), read);
        assert_eq!(stored(&baselines, "A"), None);
    }

    #[test]
    fn tests_that_a_text_over_the_bound_leaves_the_baseline_it_had() {
        let baselines = SnapshotBaselines::default();
        given(&baselines, "A", "small");
        given(&baselines, "A", &"x".repeat(MAX_BASELINE_BYTES + 1));
        assert_eq!(stored(&baselines, "A").as_deref(), Some("small"));
        let exact = "x".repeat(MAX_BASELINE_BYTES);
        given(&baselines, "A", &exact);
        assert_eq!(stored(&baselines, "A"), Some(exact));
    }

    #[test]
    fn tests_that_a_baseline_keeps_its_form_until_it_is_replaced_or_dropped() {
        let baselines = SnapshotBaselines::default();
        let read = baselines.generation(&tab("A"));
        let never = Baseline {
            text: "- button \"Go\" [ref=e2]".to_owned(),
            form: SnapshotForm {
                text: TextForm::Never,
                urls: true,
                max_tokens: 20000.0,
                inert: false,
            },
        };
        baselines.commit(&tab("A"), read, never.clone());
        assert_eq!(baselines.stored(&tab("A"), read), Some(never));
        given(&baselines, "A", "a");
        assert_eq!(
            baselines.stored(&tab("A"), read),
            Some(text_form("a")),
            "the next text comes with its own form"
        );
        // A new document drops the text and its form together.
        baselines.document_changed(&tab("A"));
        let read = baselines.generation(&tab("A"));
        assert_eq!(baselines.stored(&tab("A"), read), None);
    }

    #[test]
    fn tests_that_a_baseline_answers_its_form_as_the_prelude_names_it()
    -> Result<(), serde_json::Error> {
        let baseline = Baseline {
            text: "t".to_owned(),
            form: SnapshotForm {
                text: TextForm::LeftOut,
                urls: false,
                max_tokens: 8000.0,
                inert: false,
            },
        };
        assert_eq!(
            serde_json::to_value(&baseline)?,
            serde_json::json!({
                "text": "t",
                "form": { "text": "leftOut", "urls": false, "maxTokens": 8000.0 },
            })
        );
        Ok(())
    }

    /// The store's form and the renderer's are one form: every way a text can be decided, `inert`
    /// absent, false and true on the wire, and a fractional cap cross to `neo_snapshot::Form` and
    /// back unchanged, and the form the renderer lends is stored as it was printed.
    #[test]
    fn tests_that_a_stored_form_and_the_renderer_s_form_round_trip() -> Result<(), String> {
        // A swap made both ways would still round-trip, so each name is held to its variant.
        let texts = [
            ("kept", neo_snapshot::TextForm::Kept),
            ("leftOut", neo_snapshot::TextForm::LeftOut),
            ("always", neo_snapshot::TextForm::Always),
            ("never", neo_snapshot::TextForm::Never),
        ];
        let inerts = [None, Some(false), Some(true)];
        for (text, variant) in texts {
            for inert in inerts {
                for urls in [false, true] {
                    for max_tokens in [8000.0_f64, 2.5, 0.1, 1e9] {
                        let mut wire = serde_json::json!({
                            "text": text, "urls": urls, "maxTokens": max_tokens,
                        });
                        if let Some(inert) = inert {
                            wire["inert"] = serde_json::json!(inert);
                        }
                        let stored: SnapshotForm =
                            serde_json::from_value(wire.clone()).map_err(|e| e.to_string())?;
                        let printed = stored.form().ok_or(format!("{wire} is a form"))?;
                        assert_eq!(printed.text, variant, "{wire}");
                        assert_eq!(
                            printed.max_tokens.tokens().to_bits(),
                            max_tokens.to_bits(),
                            "{wire}"
                        );
                        assert_eq!(printed.urls, urls, "{wire}");
                        assert_eq!(printed.inert, inert == Some(true), "{wire}");
                        assert_eq!(SnapshotForm::of(printed), stored, "{wire}");
                        assert_eq!(SnapshotForm::of(printed).form(), Some(printed), "{wire}");
                    }
                }
            }
        }
        for refused in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            let stored = SnapshotForm {
                text: TextForm::Kept,
                urls: false,
                max_tokens: refused,
                inert: false,
            };
            assert_eq!(stored.form(), None, "a cap of {refused} is no call's");
        }
        Ok(())
    }

    /// Past the global budget the least-recently-used checkpoint lets a tab go first, so every
    /// stored baseline stays within budget and the evicted tab's next delta starts over whole.
    #[test]
    fn tests_that_the_global_budget_evicts_the_least_recently_used_baseline() {
        let baselines = SnapshotBaselines::with_budget(12);
        given(&baselines, "A", "aaaa");
        given(&baselines, "B", "bbbb");
        given(&baselines, "C", "cccc");
        assert_eq!(baselines.retained_bytes(), 12);
        assert_eq!(baselines.evicted_total(), 0);
        // Touch A, so B is the least recently used when D needs room.
        assert_eq!(stored(&baselines, "A").as_deref(), Some("aaaa"));
        given(&baselines, "D", "dddd");
        assert_eq!(baselines.retained_bytes(), 12);
        assert_eq!(baselines.evicted_total(), 1);
        assert_eq!(stored(&baselines, "A").as_deref(), Some("aaaa"));
        assert_eq!(stored(&baselines, "B"), None, "B was evicted");
        assert_eq!(stored(&baselines, "C").as_deref(), Some("cccc"));
        assert_eq!(stored(&baselines, "D").as_deref(), Some("dddd"));
        assert_eq!(baselines.retained_count(), 3);
    }

    /// Dropping a baseline by a new document, a close or lost events returns its bytes to the
    /// budget, and a text larger than the whole budget is not kept.
    #[test]
    fn tests_that_budget_bytes_are_returned_by_drops_and_oversized_texts_are_refused() {
        let baselines = SnapshotBaselines::with_budget(8);
        given(&baselines, "A", "aaaa");
        given(&baselines, "B", "bbbb");
        baselines.document_changed(&tab("A"));
        assert_eq!(baselines.retained_bytes(), 4);
        // The freed room lets C in without evicting B.
        given(&baselines, "C", "cccc");
        assert_eq!(baselines.retained_bytes(), 8);
        assert_eq!(baselines.evicted_total(), 0);
        let plenty = SnapshotBaselines::with_budget(4);
        given(&plenty, "A", "too-long");
        assert_eq!(stored(&plenty, "A"), None);
        assert_eq!(plenty.retained_bytes(), 0);
    }
}
