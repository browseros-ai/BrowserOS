//! Durable, pollable human-help requests (Issue 8 port of the agent19 prototype).
//!
//! A blocked agent creates a request and gets a durable `hh_…` id back
//! *immediately* (`waitMs=0` by default). Any session may then poll, list, or
//! await that id — records are keyed by request id in a shared store, not by
//! MCP session, so a successor session can adopt an in-flight request instead
//! of orphaning it. Every wait is bounded (≤120 s of clock time per call) and
//! a non-terminal return is a resumable `waiting` view, never a silent end.
//! Past its deadline a request becomes terminal `expired`, carrying the
//! page context a parent needs plus `legacyStatus: "timed_out"` so clients
//! keyed on the legacy vocabulary keep working.
//!
//! The store is authoritative: every operation re-reads it, applies lazy
//! expiry, and saves mutations back (the atomic-JSON file store survives a
//! restart; stale pending records expire on boot). Lifecycle transitions
//! (create, dedupe, supersede, resolve, cancel, expire) are emitted as
//! `tracing` events — the pre-fix registry logged nothing at all.
//!
//! This module never talks to a real browser. Page lookup is behind
//! [`PageTransport`]; the claw-server adapter pre-resolves the page and
//! passes the result in, so it constructs the service without a transport.

use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    path::PathBuf,
    sync::{
        Arc, Mutex as StdMutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::Notify;

/// The help kinds a request may name (cockpit icon selection).
pub const KINDS: [&str; 4] = ["login", "captcha", "approval", "other"];

/// Default request deadline when the caller does not say (4 minutes).
pub const DEFAULT_TTL_MS: i64 = 240_000;
/// Shortest explicit request deadline accepted.
pub const MIN_TTL_MS: i64 = 1_000;
/// Longest explicit request deadline accepted (15 minutes).
pub const MAX_TTL_MS: i64 = 900_000;
/// Default per-call bounded wait for `await_request` (30 s of clock time).
pub const DEFAULT_WAIT_MS: i64 = 30_000;
/// Hard cap on one bounded wait chunk; callers loop to keep waiting.
pub const MAX_WAIT_MS: i64 = 120_000;

/// Legacy no-open-request message, preserved verbatim from the pre-fix server.
pub const LEGACY_NO_OPEN_MESSAGE: &str = "No open human-help request is waiting (it was never opened or has already ended). A human did not hand control back here, so do not assume the block is cleared: decide whether to ask again with request_human_help or stop.";

/// Stored request status. `Pending` is stored; the wire status is `waiting`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StoredStatus {
    /// Open and waiting for a human (wire: `waiting`).
    Pending,
    /// A human handed control back (wire: `resolved`).
    Resolved,
    /// Stopped while pending (wire: `cancelled`).
    Cancelled,
    /// Deadline passed unanswered (wire: `expired`, legacy: `timed_out`).
    Expired,
    /// Replaced by a newer request for the same page (wire: `superseded`).
    Superseded,
}

impl StoredStatus {
    /// The wire status string for this stored status.
    #[must_use]
    pub fn wire_status(self) -> &'static str {
        match self {
            Self::Pending => "waiting",
            Self::Resolved => "resolved",
            Self::Cancelled => "cancelled",
            Self::Expired => "expired",
            Self::Superseded => "superseded",
        }
    }

    fn is_terminal(self) -> bool {
        self != Self::Pending
    }
}

/// One stored human-help record (the durable row).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HumanHelpRecord {
    /// Durable request id (`hh_<32 hex>` for minted ids).
    pub request_id: String,
    /// Stored status.
    pub status: StoredStatus,
    /// Logical page id the agent named (0 = unspecified; the claw adapter
    /// pre-validates, so 0 only occurs on the legacy compat path).
    pub page_id: i64,
    /// Native browser tab id pinned at request time, when known.
    pub browser_tab_id: Option<i64>,
    /// Page url captured at request time.
    pub url: Option<String>,
    /// Page title captured at request time.
    pub title: Option<String>,
    /// Help kind (`login|captcha|approval|other`), when given.
    pub kind: Option<String>,
    /// What the human is asked to do.
    pub reason: String,
    /// Optional extra context for the human.
    pub details: Option<String>,
    /// What the agent will do after hand-back.
    pub resume_hint: Option<String>,
    /// Creation time, ms since the epoch (per the injected clock).
    pub created_at_ms: i64,
    /// Last-mutation time, ms since the epoch.
    pub updated_at_ms: i64,
    /// Deadline; at/after it a pending request expires on next touch.
    pub deadline_at_ms: i64,
    /// Terminal transition time, when terminal.
    pub ended_at_ms: Option<i64>,
    /// Hand-back note from the human, when resolved (or dismiss note).
    pub resolution_note: Option<String>,
    /// Session that opened the request. Informational only — never routing.
    pub origin_session_id: Option<String>,
    /// Legacy consumption marker: set when a legacy session waiter consumes
    /// the terminal outcome. The record stays pollable/listable by id.
    #[serde(default)]
    pub consumed: bool,
}

/// Typed error view carried on `expired` requests.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HumanHelpErrorView {
    /// Machine-readable error code.
    pub code: String,
    /// Human-readable message.
    pub message: String,
    /// Whether re-asking may succeed.
    pub retryable: bool,
    /// Page the request was for, when known.
    pub page_id: Option<i64>,
    /// Request id, when known.
    pub request_id: Option<String>,
    /// Page url, when known.
    pub url: Option<String>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// The API view returned by every operation (see API-SPEC.md).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HumanHelpView {
    /// Durable request id.
    pub request_id: String,
    /// Wire status: `waiting|resolved|cancelled|expired|superseded`.
    pub status: String,
    /// Legacy status alias; present only when `expired` (`timed_out`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub legacy_status: Option<String>,
    /// Logical page id.
    pub page_id: i64,
    /// Native browser tab id, when pinned.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub browser_tab_id: Option<i64>,
    /// Page url.
    pub url: Option<String>,
    /// Page title.
    pub title: Option<String>,
    /// Help kind, when given.
    pub kind: Option<String>,
    /// What the human is asked to do.
    pub reason: String,
    /// Optional extra context.
    pub details: Option<String>,
    /// Post-hand-back plan.
    pub resume_hint: Option<String>,
    /// Creation time (ms since epoch, injected clock).
    pub created_at_ms: i64,
    /// Last mutation time.
    pub updated_at_ms: i64,
    /// Deadline time.
    pub deadline_at_ms: i64,
    /// Elapsed waiting time at view time.
    pub elapsed_ms: i64,
    /// Time until deadline; `None` once terminal.
    pub remaining_ms: Option<i64>,
    /// Terminal transition time; absent while pending.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_at_ms: Option<i64>,
    /// Hand-back note; absent when none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolution_note: Option<String>,
    /// Session that opened the request (informational only).
    pub origin_session_id: Option<String>,
    /// Human-readable status line (legacy wording preserved where it existed).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Suggested poll pacing while waiting (present only when waiting).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub poll_after_ms: Option<i64>,
    /// True only on a create that returned an already-pending request.
    #[serde(skip_serializing_if = "is_false")]
    pub deduplicated: bool,
    /// Typed error; present only when `expired`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<HumanHelpErrorView>,
}

/// A `list_requests` result: matching views (newest first) plus wire-status
/// counts over *all* records (computed before filtering, like the prototype).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HumanHelpList {
    /// Matching request views, newest first.
    pub requests: Vec<HumanHelpView>,
    /// Counts per wire status.
    pub counts: BTreeMap<String, u64>,
}

/// Optional filters for [`HumanHelpService::list_requests`].
#[derive(Clone, Debug, Default)]
pub struct ListHumanHelpFilter {
    /// Wire status filter; aliases `pending`→`waiting`, `timed_out`→`expired`.
    pub status: Option<String>,
    /// Only requests for this logical page.
    pub page_id: Option<i64>,
    /// Only requests opened by this session.
    pub origin_session_id: Option<String>,
    /// Max views returned (0 = the prototype's `max(0, limit)` empty result).
    pub limit: usize,
}

impl ListHumanHelpFilter {
    /// A filter with the default page size (50).
    #[must_use]
    pub fn new() -> Self {
        Self {
            limit: 50,
            ..Self::default()
        }
    }
}

/// Parameters for [`HumanHelpService::create_request`].
#[derive(Clone, Debug)]
pub struct CreateHumanHelpRequest {
    /// Logical page id (≥1 required when a transport is configured).
    pub page_id: i64,
    /// Native browser tab id pinned at request time, when pre-resolved.
    pub browser_tab_id: Option<i64>,
    /// Page url, when pre-resolved (a transport's info wins when present).
    pub url: Option<String>,
    /// Page title, when pre-resolved.
    pub title: Option<String>,
    /// What the human is asked to do (required, non-blank).
    pub reason: String,
    /// Optional extra context.
    pub details: Option<String>,
    /// Post-hand-back plan.
    pub resume_hint: Option<String>,
    /// Help kind; validated against [`KINDS`] when present.
    pub kind: Option<String>,
    /// Request deadline in ms; clamped to [`MIN_TTL_MS`]..[`MAX_TTL_MS`].
    /// `None` uses the service default ttl unclamped (the claw adapter's
    /// legacy 1200 s cap passes through here).
    pub ttl_ms: Option<i64>,
    /// One bounded await chunk after creating (0 = return immediately).
    pub wait_ms: i64,
    /// Replace a pending request for the same page instead of returning it.
    pub supersede: bool,
    /// Session opening the request (informational; enables legacy fallback).
    pub origin_session_id: Option<String>,
    /// Caller-supplied id (claw-server legacy compat path). `None` mints
    /// the next id from the service's id factory.
    pub request_id: Option<String>,
}

/// A typed human-help failure (JSON-serialisable via fields).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HumanHelpError {
    /// Machine-readable code (`invalid_input`, `page_not_found`, …).
    pub code: String,
    /// Human-readable message (legacy wording preserved where it existed).
    pub message: String,
    /// Whether the caller may retry.
    pub retryable: bool,
    /// Page involved, when known.
    pub page_id: Option<i64>,
    /// Request involved, when known.
    pub request_id: Option<String>,
}

impl HumanHelpError {
    /// `invalid_input` failure (missing/invalid page, reason, or kind).
    #[must_use]
    pub fn invalid_input(message: impl Into<String>, page_id: Option<i64>) -> Self {
        Self {
            code: "invalid_input".to_string(),
            message: message.into(),
            retryable: false,
            page_id,
            request_id: None,
        }
    }

    /// `page_not_found` failure from a [`PageTransport`].
    #[must_use]
    pub fn page_not_found(page_id: i64) -> Self {
        Self {
            code: "page_not_found".to_string(),
            message: format!(
                "request_human_help: page {page_id} is not one of your open pages."
            ),
            retryable: true,
            page_id: Some(page_id),
            request_id: None,
        }
    }

    /// `request_not_found` failure for an unknown id.
    #[must_use]
    pub fn request_not_found(request_id: &str) -> Self {
        Self {
            code: "request_not_found".to_string(),
            message: format!(
                "No human-help request with id {request_id} (it was never opened, or has been pruned). Use list_human_help to see current requests."
            ),
            retryable: false,
            page_id: None,
            request_id: Some(request_id.to_string()),
        }
    }

    /// The preserved legacy no-open-request failure.
    #[must_use]
    pub fn no_open_request() -> Self {
        Self {
            code: "no_open_request".to_string(),
            message: LEGACY_NO_OPEN_MESSAGE.to_string(),
            retryable: false,
            page_id: None,
            request_id: None,
        }
    }

    /// `ambiguous_request`: session fallback found more than one pending.
    #[must_use]
    pub fn ambiguous_request() -> Self {
        Self {
            code: "ambiguous_request".to_string(),
            message: "await_human_help: more than one open request; pass requestId (see list_human_help).".to_string(),
            retryable: true,
            page_id: None,
            request_id: None,
        }
    }
}

impl std::fmt::Display for HumanHelpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for HumanHelpError {}

/// Result alias for human-help operations.
pub type HumanHelpResult<T> = Result<T, HumanHelpError>;

/// Source of the current time in ms (injected so tests never wait).
pub trait HumanHelpClock: Send + Sync {
    /// Current time, ms since the epoch.
    fn now_ms(&self) -> i64;
}

/// Wall-clock [`HumanHelpClock`].
#[derive(Debug, Default)]
pub struct SystemClock;

impl HumanHelpClock for SystemClock {
    fn now_ms(&self) -> i64 {
        let now = SystemTime::now();
        now.duration_since(UNIX_EPOCH)
            .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
            .unwrap_or(0)
    }
}

/// Manual clock for tests: time only moves when the test says so.
#[derive(Debug, Clone)]
pub struct FakeClock {
    now: Arc<StdMutex<i64>>,
}

impl FakeClock {
    /// A fake clock starting at `start_ms` (default test epoch).
    #[must_use]
    pub fn new(start_ms: i64) -> Self {
        Self {
            now: Arc::new(StdMutex::new(start_ms)),
        }
    }

    /// Advance the clock by `delta_ms`; returns the new time.
    pub fn advance_ms(&self, delta_ms: i64) -> i64 {
        let mut now = self
            .now
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *now += delta_ms;
        *now
    }

    /// Set the clock to an absolute time.
    pub fn set_ms(&self, value: i64) {
        let mut now = self
            .now
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *now = value;
    }
}

impl Default for FakeClock {
    fn default() -> Self {
        Self::new(1_700_000_000_000)
    }
}

impl HumanHelpClock for FakeClock {
    fn now_ms(&self) -> i64 {
        *self
            .now
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Mints request ids.
pub trait HumanHelpIdFactory: Send + Sync {
    /// A fresh `hh_<32 hex>` id.
    fn new_id(&self) -> String;
}

/// Deterministic ids for tests: `hh_0000…001`, `hh_0000…002`, …
#[derive(Debug, Default)]
pub struct SequentialIds {
    next: AtomicU64,
}

impl SequentialIds {
    /// A fresh sequential factory starting at 1.
    #[must_use]
    pub fn new() -> Self {
        Self {
            next: AtomicU64::new(1),
        }
    }
}

impl HumanHelpIdFactory for SequentialIds {
    fn new_id(&self) -> String {
        let n = self.next.fetch_add(1, Ordering::Relaxed);
        format!("hh_{n:032x}")
    }
}

/// UUIDv7 ids (`hh_` + 32 lowercase hex).
#[derive(Debug, Default)]
pub struct UuidIds;

impl HumanHelpIdFactory for UuidIds {
    fn new_id(&self) -> String {
        format!("hh_{}", uuid::Uuid::now_v7().simple())
    }
}

/// Page facts captured at request time.
#[derive(Clone, Debug, Default)]
pub struct PageInfo {
    /// Logical page id.
    pub page_id: i64,
    /// Native browser tab id, when the transport knows it.
    pub browser_tab_id: Option<i64>,
    /// Page url.
    pub url: Option<String>,
    /// Page title.
    pub title: Option<String>,
}

/// Resolves a logical page id to its current facts (or a typed error).
pub trait PageTransport: Send + Sync {
    ///Facts for `page_id`, or [`HumanHelpError::page_not_found`].
    fn resolve_page(&self, page_id: i64) -> HumanHelpResult<PageInfo>;
}

/// Test transport: a fixed page table.
#[derive(Debug, Default)]
pub struct FakePageTransport {
    pages: HashMap<i64, PageInfo>,
}

impl FakePageTransport {
    /// A transport over a fixed page table.
    #[must_use]
    pub fn new(pages: HashMap<i64, PageInfo>) -> Self {
        Self { pages }
    }
}

impl PageTransport for FakePageTransport {
    fn resolve_page(&self, page_id: i64) -> HumanHelpResult<PageInfo> {
        self.pages
            .get(&page_id)
            .cloned()
            .ok_or_else(|| HumanHelpError::page_not_found(page_id))
    }
}

/// The durable record table behind [`HumanHelpService`]. Implementations
/// must treat the store itself as authoritative: the service re-reads it on
/// every operation, so two services over one shared store stay coherent.
pub trait HumanHelpStore: Send + Sync {
    /// All stored records (order unspecified).
    fn load(&self) -> Vec<HumanHelpRecord>;
    /// Replace the whole table (human-help volume is a handful of records).
    fn save(&self, records: &[HumanHelpRecord]);
}

/// Process-local store. Clone handles (and `Arc` wrappers) share one table,
/// modelling one server process serving many MCP sessions.
#[derive(Debug, Clone, Default)]
pub struct MemoryHumanHelpStore {
    records: Arc<StdMutex<Vec<HumanHelpRecord>>>,
}

impl MemoryHumanHelpStore {
    /// An empty shared in-memory store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl HumanHelpStore for MemoryHumanHelpStore {
    fn load(&self) -> Vec<HumanHelpRecord> {
        self.records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn save(&self, records: &[HumanHelpRecord]) {
        let mut slot = self
            .records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *slot = records.to_vec();
    }
}

/// Durable store: the whole table as JSON, atomically replaced
/// (write-temp + fsync + rename) so a crash cannot leave a half table.
/// A missing file loads empty; a corrupt file logs a warning and loads
/// empty rather than failing server start (records are short-lived).
#[derive(Debug, Clone)]
pub struct JsonFileHumanHelpStore {
    path: PathBuf,
}

impl JsonFileHumanHelpStore {
    /// A store persisted at `path` (created on first save).
    #[must_use]
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// The file this store persists to.
    #[must_use]
    pub fn path(&self) -> &std::path::Path {
        &self.path
    }
}

impl HumanHelpStore for JsonFileHumanHelpStore {
    fn load(&self) -> Vec<HumanHelpRecord> {
        let text = match std::fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
            Err(error) => {
                tracing::warn!(path=%self.path.display(), %error, "human-help store unreadable; starting empty");
                return Vec::new();
            }
        };
        match serde_json::from_str(&text) {
            Ok(records) => records,
            Err(error) => {
                tracing::warn!(path=%self.path.display(), %error, "human-help store corrupt; starting empty");
                Vec::new()
            }
        }
    }

    fn save(&self, records: &[HumanHelpRecord]) {
        let text = match serde_json::to_string_pretty(records) {
            Ok(text) => text,
            Err(error) => {
                tracing::warn!(%error, "human-help store serialize failed; records not persisted");
                return;
            }
        };
        if let Some(parent) = self.path.parent()
            && let Err(error) = std::fs::create_dir_all(parent)
        {
            tracing::warn!(path=%parent.display(), %error, "human-help store dir create failed");
            return;
        }
        let tmp = PathBuf::from(format!("{}.tmp", self.path.display()));
        let write = (|| -> std::io::Result<()> {
            std::fs::write(&tmp, text.as_bytes())?;
            // fsync before the rename so a crash cannot rename a torn file.
            let file = std::fs::File::open(&tmp)?;
            file.sync_all()?;
            std::fs::rename(&tmp, &self.path)
        })();
        if let Err(error) = write {
            tracing::warn!(path=%self.path.display(), %error, "human-help store write failed");
        }
    }
}

struct State {
    records: HashMap<String, HumanHelpRecord>,
}

/// The durable human-help service. See the module docs for the semantics.
pub struct HumanHelpService {
    store: Arc<dyn HumanHelpStore>,
    clock: Arc<dyn HumanHelpClock>,
    transport: Option<Arc<dyn PageTransport>>,
    ids: Arc<dyn HumanHelpIdFactory>,
    default_ttl_ms: i64,
    state: StdMutex<State>,
    changed: Notify,
}

impl HumanHelpService {
    /// A service with UUID ids, no page transport, and the default ttl.
    /// Pending records past their deadline expire on boot (logged).
    #[must_use]
    pub fn new(store: Arc<dyn HumanHelpStore>, clock: Arc<dyn HumanHelpClock>) -> Self {
        Self::with_parts(store, clock, None, Arc::new(UuidIds), DEFAULT_TTL_MS)
    }

    /// A service whose creates resolve pages through `transport`
    /// (the prototype/test wiring; production pre-resolves instead).
    #[must_use]
    pub fn with_transport(
        store: Arc<dyn HumanHelpStore>,
        clock: Arc<dyn HumanHelpClock>,
        transport: Arc<dyn PageTransport>,
    ) -> Self {
        Self::with_parts(store, clock, Some(transport), Arc::new(UuidIds), DEFAULT_TTL_MS)
    }

    /// A fully wired service.
    #[must_use]
    pub fn with_parts(
        store: Arc<dyn HumanHelpStore>,
        clock: Arc<dyn HumanHelpClock>,
        transport: Option<Arc<dyn PageTransport>>,
        ids: Arc<dyn HumanHelpIdFactory>,
        default_ttl_ms: i64,
    ) -> Self {
        let service = Self {
            store,
            clock,
            transport,
            ids,
            default_ttl_ms,
            state: StdMutex::new(State {
                records: HashMap::new(),
            }),
            changed: Notify::new(),
        };
        // Boot: load the table and expire anything stale, so a restart
        // never resurrects an unanswered request past its deadline.
        let mut state = service.lock_state();
        service.refresh_locked(&mut state);
        service.touch_all_locked(&mut state);
        drop(state);
        service
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn refresh_locked(&self, state: &mut State) {
        state.records = self
            .store
            .load()
            .into_iter()
            .map(|record| (record.request_id.clone(), record))
            .collect();
    }

    fn save_locked(&self, state: &State) {
        let mut records: Vec<HumanHelpRecord> = state.records.values().cloned().collect();
        records.sort_by(|a, b| {
            a.created_at_ms
                .cmp(&b.created_at_ms)
                .then_with(|| a.request_id.cmp(&b.request_id))
        });
        self.store.save(&records);
    }

    /// Lazy expiry: pending past deadline → `expired`. Returns true on change.
    fn touch_locked(&self, record: &mut HumanHelpRecord) -> bool {
        if record.status == StoredStatus::Pending {
            let now = self.clock.now_ms();
            if now >= record.deadline_at_ms {
                record.status = StoredStatus::Expired;
                record.updated_at_ms = now;
                record.ended_at_ms = Some(now);
                tracing::warn!(
                    request_id = %record.request_id,
                    page_id = record.page_id,
                    url = record.url.as_deref().unwrap_or(""),
                    elapsed_ms = now - record.created_at_ms,
                    "human-help request expired unanswered"
                );
                return true;
            }
        }
        false
    }

    fn touch_all_locked(&self, state: &mut State) -> bool {
        let mut changed = false;
        for record in state.records.values_mut() {
            changed = self.touch_locked(record) || changed;
        }
        if changed {
            self.save_locked(state);
            self.changed.notify_waiters();
        }
        changed
    }

    fn view_of(record: &HumanHelpRecord, now: i64) -> HumanHelpView {
        let elapsed = (now - record.created_at_ms).max(0);
        let mut view = HumanHelpView {
            request_id: record.request_id.clone(),
            status: record.status.wire_status().to_string(),
            legacy_status: None,
            page_id: record.page_id,
            browser_tab_id: record.browser_tab_id,
            url: record.url.clone(),
            title: record.title.clone(),
            kind: record.kind.clone(),
            reason: record.reason.clone(),
            details: record.details.clone(),
            resume_hint: record.resume_hint.clone(),
            created_at_ms: record.created_at_ms,
            updated_at_ms: record.updated_at_ms,
            deadline_at_ms: record.deadline_at_ms,
            elapsed_ms: elapsed,
            remaining_ms: (record.status == StoredStatus::Pending)
                .then(|| (record.deadline_at_ms - now).max(0)),
            ended_at_ms: record.ended_at_ms,
            resolution_note: record.resolution_note.clone(),
            origin_session_id: record.origin_session_id.clone(),
            message: None,
            poll_after_ms: None,
            deduplicated: false,
            error: None,
        };
        match record.status {
            StoredStatus::Pending => {
                view.message = Some(format!(
                    "Still waiting for a human ({}s so far). Call await_human_help to keep waiting; do nothing else on the page.",
                    elapsed / 1000
                ));
                view.poll_after_ms = Some(5_000);
            }
            StoredStatus::Expired => {
                let message = format!(
                    "No human responded in time for page {} ({}). Decide whether to ask again with request_human_help or stop.",
                    record.page_id,
                    record.url.as_deref().unwrap_or("unknown url")
                );
                view.legacy_status = Some("timed_out".to_string());
                view.error = Some(HumanHelpErrorView {
                    code: "human_help_expired".to_string(),
                    message: message.clone(),
                    retryable: true,
                    page_id: Some(record.page_id),
                    request_id: Some(record.request_id.clone()),
                    url: record.url.clone(),
                });
                view.message = Some(message);
            }
            StoredStatus::Resolved => {
                view.message = Some(
                    "A human finished and handed control back. Continue the task.".to_string(),
                );
            }
            StoredStatus::Cancelled => {
                view.message =
                    Some("The human-help wait was stopped. Do not continue this task.".to_string());
            }
            StoredStatus::Superseded => {
                view.message = Some(
                    "This request was superseded by a newer request for the same page.".to_string(),
                );
            }
        }
        view
    }

    /// Refresh, touch one record, save if it expired, and clone it out.
    fn snapshot_locked(
        &self,
        state: &mut State,
        request_id: &str,
    ) -> HumanHelpResult<HumanHelpRecord> {
        self.refresh_locked(state);
        let changed = {
            let record = state
                .records
                .get_mut(request_id)
                .ok_or_else(|| HumanHelpError::request_not_found(request_id))?;
            let changed = self.touch_locked(record);
            let snapshot = record.clone();
            (changed, snapshot)
        };
        if changed.0 {
            self.save_locked(state);
            self.changed.notify_waiters();
        }
        Ok(changed.1)
    }

    /// Create (or de-duplicate) a request. Returns immediately unless
    /// `wait_ms > 0`, in which case it behaves like one bounded await chunk.
    pub async fn create_request(
        &self,
        request: CreateHumanHelpRequest,
    ) -> HumanHelpResult<HumanHelpView> {
        if request.reason.trim().is_empty() {
            return Err(HumanHelpError::invalid_input(
                "request_human_help: \"reason\" is required (a short line saying what you need a human to do).",
                Some(request.page_id),
            ));
        }
        if let Some(kind) = request.kind.as_deref()
            && !KINDS.contains(&kind)
        {
            return Err(HumanHelpError::invalid_input(
                format!(
                    "request_human_help: \"kind\" must be one of {}.",
                    KINDS.join(", ")
                ),
                Some(request.page_id),
            ));
        }
        let ttl_ms = match request.ttl_ms {
            Some(ttl) => ttl.clamp(MIN_TTL_MS, MAX_TTL_MS),
            None => self.default_ttl_ms,
        };

        // Page facts: a configured transport resolves (and validates) the
        // page; without one the caller pre-resolved and passes facts in.
        let (mut browser_tab_id, mut url, mut title) =
            (request.browser_tab_id, request.url.clone(), request.title.clone());
        if let Some(transport) = &self.transport {
            if request.page_id < 1 {
                return Err(HumanHelpError::invalid_input(
                    "request_human_help: \"page\" is required (the id of the page that needs a person, the same number you pass to snapshot and act).",
                    Some(request.page_id),
                ));
            }
            let info = transport.resolve_page(request.page_id)?;
            browser_tab_id = info.browser_tab_id.or(browser_tab_id);
            url = info.url.or(url);
            title = info.title.or(title);
        } else if request.page_id < 0 {
            return Err(HumanHelpError::invalid_input(
                "request_human_help: \"page\" is required (the id of the page that needs a person, the same number you pass to snapshot and act).",
                Some(request.page_id),
            ));
        }

        let now = self.clock.now_ms();
        let request_id = {
            let mut state = self.lock_state();
            self.refresh_locked(&mut state);
            self.touch_all_locked(&mut state);

            if request.page_id >= 1 {
                let existing_id = state
                    .records
                    .values()
                    .filter(|r| r.page_id == request.page_id && r.status == StoredStatus::Pending)
                    .map(|r| r.request_id.clone())
                    .min_by_key(|id| {
                        state
                            .records
                            .get(id)
                            .map_or(0, |record| record.created_at_ms)
                    });
                if let Some(existing_id) = existing_id {
                    if !request.supersede {
                        let existing = state
                            .records
                            .get(&existing_id)
                            .ok_or_else(|| HumanHelpError::request_not_found(&existing_id))?;
                        tracing::info!(
                            request_id = %existing_id,
                            page_id = request.page_id,
                            "human-help request de-duplicated (already pending for page)"
                        );
                        let mut view = Self::view_of(existing, now);
                        view.deduplicated = true;
                        return Ok(view);
                    }
                    if let Some(old) = state.records.get_mut(&existing_id) {
                        old.status = StoredStatus::Superseded;
                        old.updated_at_ms = now;
                        old.ended_at_ms = Some(now);
                    }
                    tracing::info!(
                        request_id = %existing_id,
                        page_id = request.page_id,
                        "human-help request superseded by a newer request for the same page"
                    );
                }
            }

            let request_id = request
                .request_id
                .clone()
                .unwrap_or_else(|| self.ids.new_id());
            if state.records.contains_key(&request_id) {
                // Idempotent re-create under a caller-supplied id.
                let existing = state
                    .records
                    .get(&request_id)
                    .ok_or_else(|| HumanHelpError::request_not_found(&request_id))?;
                return Ok(Self::view_of(existing, now));
            }
            let record = HumanHelpRecord {
                request_id: request_id.clone(),
                status: StoredStatus::Pending,
                page_id: request.page_id,
                browser_tab_id,
                url: url.clone(),
                title: title.clone(),
                kind: request.kind.clone(),
                reason: request.reason.trim().to_string(),
                details: request.details.clone(),
                resume_hint: request.resume_hint.clone(),
                created_at_ms: now,
                updated_at_ms: now,
                deadline_at_ms: now + ttl_ms,
                ended_at_ms: None,
                resolution_note: None,
                origin_session_id: request.origin_session_id.clone(),
                consumed: false,
            };
            state.records.insert(request_id.clone(), record);
            self.save_locked(&state);
            self.changed.notify_waiters();
            tracing::info!(
                request_id = %request_id,
                page_id = request.page_id,
                kind = request.kind.as_deref().unwrap_or(""),
                ttl_ms,
                "human-help request created"
            );
            request_id
        };

        if request.wait_ms > 0 {
            return self
                .await_request(Some(&request_id), request.wait_ms, None)
                .await;
        }
        self.poll_request(&request_id).await
    }

    /// Bounded blocking wait. Suspends up to `wait_ms` of clock time, then
    /// returns the current view — terminal, or still `waiting` (resumable
    /// by id, never a silent end). With no `request_id`, the legacy
    /// session-keyed fallback adopts the caller's sole pending request.
    pub async fn await_request(
        &self,
        request_id: Option<&str>,
        wait_ms: i64,
        origin_session_id: Option<&str>,
    ) -> HumanHelpResult<HumanHelpView> {
        let wait_ms = wait_ms.clamp(0, MAX_WAIT_MS);
        let request_id = match request_id {
            Some(id) => id.to_string(),
            None => {
                let mut state = self.lock_state();
                self.refresh_locked(&mut state);
                self.touch_all_locked(&mut state);
                let mine: Vec<String> = state
                    .records
                    .values()
                    .filter(|r| {
                        r.status == StoredStatus::Pending
                            && (origin_session_id.is_none()
                                || r.origin_session_id.as_deref() == origin_session_id)
                    })
                    .map(|r| r.request_id.clone())
                    .collect();
                match mine.len() {
                    0 => return Err(HumanHelpError::no_open_request()),
                    1 => mine.into_iter().next().unwrap_or_default(),
                    _ => return Err(HumanHelpError::ambiguous_request()),
                }
            }
        };
        let wait_deadline = self.clock.now_ms() + wait_ms;
        loop {
            let record = {
                let mut state = self.lock_state();
                self.snapshot_locked(&mut state, &request_id)?
            };
            let now = self.clock.now_ms();
            if record.status.is_terminal() {
                return Ok(Self::view_of(&record, now));
            }
            let remaining = wait_deadline - now;
            if remaining <= 0 {
                return Ok(Self::view_of(&record, now));
            }
            // Short real slice: resolves notify instantly; a fake-clock jump
            // (or the deadline passing) is noticed within one slice.
            let slice = Duration::from_millis(u64::try_from(remaining.clamp(5, 25)).unwrap_or(25));
            let _ = tokio::time::timeout(slice, self.changed.notified()).await;
        }
    }

    /// Non-blocking snapshot by request id. Never blocks.
    pub async fn poll_request(&self, request_id: &str) -> HumanHelpResult<HumanHelpView> {
        let record = {
            let mut state = self.lock_state();
            self.snapshot_locked(&mut state, request_id)?
        };
        Ok(Self::view_of(&record, self.clock.now_ms()))
    }

    /// Alias for [`Self::poll_request`].
    pub async fn get_request(&self, request_id: &str) -> HumanHelpResult<HumanHelpView> {
        self.poll_request(request_id).await
    }

    /// The API view for a record snapshot at the current clock time.
    #[must_use]
    pub fn view_for_record(&self, record: &HumanHelpRecord) -> HumanHelpView {
        Self::view_of(record, self.clock.now_ms())
    }

    /// The stored record for one id (refreshed and expiry-touched), if any.
    #[must_use]
    pub fn record_by_id(&self, request_id: &str) -> Option<HumanHelpRecord> {
        let mut state = self.lock_state();
        self.snapshot_locked(&mut state, request_id).ok()
    }

    /// The pending record opened by `origin_session_id`, if any (legacy
    /// session-keyed lookup; the newest pending wins).
    #[must_use]
    pub fn pending_by_session(&self, origin_session_id: &str) -> Option<HumanHelpRecord> {
        let mut state = self.lock_state();
        self.refresh_locked(&mut state);
        self.touch_all_locked(&mut state);
        state
            .records
            .values()
            .filter(|r| r.status == StoredStatus::Pending && r.origin_session_id.as_deref() == Some(origin_session_id))
            .max_by_key(|r| r.created_at_ms)
            .cloned()
    }

    /// Mark a record consumed by a legacy waiter (record stays by id).
    pub fn mark_consumed(&self, request_id: &str) -> bool {
        let mut state = self.lock_state();
        self.refresh_locked(&mut state);
        match state.records.get_mut(request_id) {
            Some(record) => {
                record.consumed = true;
                self.save_locked(&state);
                true
            }
            None => false,
        }
    }

    /// All requests (newest first), optionally filtered. Any caller may
    /// list — this is how a new session discovers and adopts a request.
    #[must_use]
    pub fn list_requests(&self, filter: &ListHumanHelpFilter) -> HumanHelpList {
        let wanted = filter.status.as_deref().map(|status| match status {
            "pending" => "waiting".to_string(),
            "timed_out" => "expired".to_string(),
            other => other.to_string(),
        });
        let mut state = self.lock_state();
        self.refresh_locked(&mut state);
        self.touch_all_locked(&mut state);
        let now = self.clock.now_ms();
        let mut counts: BTreeMap<String, u64> = [
            ("waiting", 0),
            ("resolved", 0),
            ("cancelled", 0),
            ("expired", 0),
            ("superseded", 0),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        let mut sorted: Vec<&HumanHelpRecord> = state.records.values().collect();
        sorted.sort_by(|a, b| {
            b.created_at_ms
                .cmp(&a.created_at_ms)
                .then_with(|| b.request_id.cmp(&a.request_id))
        });
        let mut requests = Vec::new();
        for record in sorted {
            let view = Self::view_of(record, now);
            *counts.entry(view.status.clone()).or_default() += 1;
            if let Some(wanted_status) = &wanted
                && view.status != *wanted_status
            {
                continue;
            }
            if filter.page_id.is_some_and(|page| view.page_id != page) {
                continue;
            }
            if let Some(origin) = &filter.origin_session_id
                && view.origin_session_id.as_deref() != Some(origin.as_str())
            {
                continue;
            }
            requests.push(view);
        }
        requests.truncate(filter.limit);
        HumanHelpList { requests, counts }
    }

    fn transition(
        &self,
        request_id: &str,
        note: Option<String>,
        target: StoredStatus,
        verb: &str,
    ) -> HumanHelpResult<HumanHelpView> {
        let mut state = self.lock_state();
        self.refresh_locked(&mut state);
        let record = state
            .records
            .get_mut(request_id)
            .ok_or_else(|| HumanHelpError::request_not_found(request_id))?;
        // Deadline wins ties: touching first means a transition arriving
        // at/after expiry leaves the request expired.
        let expired_now = self.touch_locked(record);
        if record.status == StoredStatus::Pending {
            let now = self.clock.now_ms();
            record.status = target;
            record.updated_at_ms = now;
            record.ended_at_ms = Some(now);
            record.resolution_note = note;
            tracing::info!(
                request_id = %record.request_id,
                page_id = record.page_id,
                transition = verb,
                "human-help request transition"
            );
        }
        let view = Self::view_of(record, self.clock.now_ms());
        if expired_now || record.status == target {
            self.save_locked(&state);
            self.changed.notify_waiters();
        }
        Ok(view)
    }

    /// Model of cockpit hand-back. Resolving at/after expiry leaves the
    /// request `expired` (deadline wins the tie).
    pub async fn resolve_request(
        &self,
        request_id: &str,
        note: Option<String>,
    ) -> HumanHelpResult<HumanHelpView> {
        // `transition` logs via the verb phrase passed below.
        let result = self.transition(request_id, note, StoredStatus::Resolved, "resolved");
        result
    }

    /// Cancel a pending request (stop / dismiss).
    pub async fn cancel_request(
        &self,
        request_id: &str,
        note: Option<String>,
    ) -> HumanHelpResult<HumanHelpView> {
        self.transition(request_id, note, StoredStatus::Cancelled, "cancelled")
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    const PAGE_URL: &str = "https://vault.bitwarden.com/#/login";

    fn page() -> PageInfo {
        PageInfo {
            page_id: 1378,
            browser_tab_id: Some(1413057993),
            url: Some(PAGE_URL.to_string()),
            title: Some("Bitwarden".to_string()),
        }
    }

    fn make_service(
        clock: &FakeClock,
        store: Arc<dyn HumanHelpStore>,
    ) -> HumanHelpService {
        let mut pages = HashMap::new();
        pages.insert(1378, page());
        pages.insert(
            42,
            PageInfo {
                page_id: 42,
                browser_tab_id: Some(42),
                url: Some("https://example.com/".to_string()),
                title: None,
            },
        );
        HumanHelpService::with_parts(
            store,
            Arc::new(clock.clone()),
            Some(Arc::new(FakePageTransport::new(pages))),
            Arc::new(SequentialIds::new()),
            DEFAULT_TTL_MS,
        )
    }

    fn make() -> (HumanHelpService, FakeClock) {
        let clock = FakeClock::default();
        let svc = make_service(&clock, Arc::new(MemoryHumanHelpStore::new()));
        (svc, clock)
    }

    fn create(_svc: &HumanHelpService, page_id: i64, reason: &str) -> CreateHumanHelpRequest {
        CreateHumanHelpRequest {
            page_id,
            browser_tab_id: None,
            url: None,
            title: None,
            reason: reason.to_string(),
            details: None,
            resume_hint: None,
            kind: Some("login".to_string()),
            ttl_ms: None,
            wait_ms: 0,
            supersede: false,
            origin_session_id: None,
            request_id: None,
        }
    }

    #[tokio::test]
    async fn create_returns_durable_id_immediately() {
        let (svc, _) = make();
        let mut req = create(&svc, 1378, "Enter vault password");
        req.resume_hint = Some("then create the entry".to_string());
        req.origin_session_id = Some("sess-A".to_string());
        let view = svc.create_request(req).await.unwrap();
        assert_eq!(view.status, "waiting");
        assert!(view.request_id.starts_with("hh_"));
        assert_eq!(view.page_id, 1378);
        assert_eq!(view.url.as_deref(), Some(PAGE_URL));
        assert_eq!(view.elapsed_ms, 0);
        assert!(view.remaining_ms.unwrap_or(0) > 0);
    }

    #[tokio::test]
    async fn poll_waiting_then_resolved() {
        let (svc, clock) = make();
        let created = svc.create_request(create(&svc, 1378, "Sign in")).await.unwrap();
        clock.advance_ms(12_000);
        let waiting = svc.poll_request(&created.request_id).await.unwrap();
        assert_eq!(waiting.status, "waiting");
        assert_eq!(waiting.request_id, created.request_id);
        assert_eq!(waiting.elapsed_ms, 12_000);
        assert!(waiting
            .message
            .as_deref()
            .unwrap_or_default()
            .contains("Still waiting for a human (12s so far)"));

        let resolved = svc
            .resolve_request(&created.request_id, Some("human signed in".to_string()))
            .await
            .unwrap();
        assert_eq!(resolved.status, "resolved");
        assert_eq!(
            svc.poll_request(&created.request_id).await.unwrap().status,
            "resolved"
        );
    }

    #[tokio::test]
    async fn list_shows_pending_and_counts() {
        let (svc, _) = make();
        let mut req = create(&svc, 1378, "Sign in");
        req.origin_session_id = Some("sess-A".to_string());
        svc.create_request(req).await.unwrap();
        let listing = svc.list_requests(&ListHumanHelpFilter::new());
        assert_eq!(listing.requests.len(), 1);
        assert_eq!(listing.requests[0].status, "waiting");
        assert_eq!(listing.counts.get("waiting"), Some(&1));
        let waiting = ListHumanHelpFilter {
            status: Some("waiting".to_string()),
            ..ListHumanHelpFilter::new()
        };
        assert_eq!(svc.list_requests(&waiting).requests.len(), 1);
        let resolved = ListHumanHelpFilter {
            status: Some("resolved".to_string()),
            ..ListHumanHelpFilter::new()
        };
        assert_eq!(svc.list_requests(&resolved).requests.len(), 0);
        let other_page = ListHumanHelpFilter {
            page_id: Some(999),
            ..ListHumanHelpFilter::new()
        };
        assert_eq!(svc.list_requests(&other_page).requests.len(), 0);
    }

    #[tokio::test]
    async fn deadline_expires_with_page_context() {
        let (svc, clock) = make();
        let mut req = create(&svc, 1378, "Sign in");
        req.ttl_ms = Some(60_000);
        let created = svc.create_request(req).await.unwrap();
        clock.advance_ms(61_000);
        let view = svc.poll_request(&created.request_id).await.unwrap();
        assert_eq!(view.status, "expired");
        assert_eq!(view.legacy_status.as_deref(), Some("timed_out"));
        assert_eq!(view.page_id, 1378);
        assert_eq!(view.url.as_deref(), Some(PAGE_URL));
        assert_eq!(view.request_id, created.request_id);
        let error = view.error.unwrap();
        assert_eq!(error.code, "human_help_expired");
        assert!(error.retryable);
        assert_eq!(error.page_id, Some(1378));
    }

    #[tokio::test]
    async fn timed_out_filter_alias() {
        let (svc, clock) = make();
        let mut req = create(&svc, 1378, "Sign in");
        req.ttl_ms = Some(5_000);
        svc.create_request(req).await.unwrap();
        clock.advance_ms(6_000);
        for status in ["timed_out", "expired"] {
            let filter = ListHumanHelpFilter {
                status: Some(status.to_string()),
                ..ListHumanHelpFilter::new()
            };
            assert_eq!(svc.list_requests(&filter).requests.len(), 1, "{status}");
        }
    }

    #[tokio::test]
    async fn resolve_after_expiry_stays_expired() {
        let (svc, clock) = make();
        let mut req = create(&svc, 1378, "Sign in");
        req.ttl_ms = Some(5_000);
        let created = svc.create_request(req).await.unwrap();
        clock.advance_ms(6_000);
        assert_eq!(
            svc.resolve_request(&created.request_id, None)
                .await
                .unwrap()
                .status,
            "expired"
        );
    }

    #[tokio::test]
    async fn await_returns_waiting_after_chunk_budget() {
        let (svc, clock) = make();
        let mut req = create(&svc, 1378, "Sign in");
        req.ttl_ms = Some(240_000);
        let created = svc.create_request(req).await.unwrap();
        let clock2 = clock.clone();
        let svc2 = std::sync::Arc::new(svc);
        let id = created.request_id.clone();
        let handle = tokio::spawn(async move {
            svc2.await_request(Some(&id), 30_000, None).await
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        clock2.advance_ms(31_000);
        let view = tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("await thread hung")
            .expect("await panicked")
            .unwrap();
        assert_eq!(view.status, "waiting");
        assert_eq!(view.request_id, created.request_id);
        assert_eq!(view.elapsed_ms, 31_000);
    }

    #[tokio::test]
    async fn await_unblocks_on_resolve() {
        let clock = FakeClock::default();
        let store: Arc<dyn HumanHelpStore> = Arc::new(MemoryHumanHelpStore::new());
        let svc = Arc::new(make_service(&clock, store));
        let mut req = create(&svc, 1378, "Sign in");
        req.ttl_ms = Some(240_000);
        let created = svc.create_request(req).await.unwrap();
        let id = created.request_id.clone();
        let svc2 = svc.clone();
        let handle =
            tokio::spawn(async move { svc2.await_request(Some(&id), 120_000, None).await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        svc.resolve_request(&created.request_id, None).await.unwrap();
        let view = tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("await hung")
            .expect("await panicked")
            .unwrap();
        assert_eq!(view.status, "resolved");
    }

    #[tokio::test]
    async fn nonblocking_poll_during_blocked_await() {
        let clock = FakeClock::default();
        let store: Arc<dyn HumanHelpStore> = Arc::new(MemoryHumanHelpStore::new());
        let svc = Arc::new(make_service(&clock, store));
        let mut req = create(&svc, 1378, "Sign in");
        req.ttl_ms = Some(240_000);
        let created = svc.create_request(req).await.unwrap();
        let id = created.request_id.clone();
        let svc2 = svc.clone();
        let handle =
            tokio::spawn(async move { svc2.await_request(Some(&id), 120_000, None).await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!handle.is_finished());
        let started = std::time::Instant::now();
        assert_eq!(
            svc.poll_request(&created.request_id).await.unwrap().status,
            "waiting"
        );
        assert_eq!(svc.list_requests(&ListHumanHelpFilter::new()).requests.len(), 1);
        let other = svc
            .create_request({
                let mut r = create(&svc, 42, "Approve payment");
                r.kind = Some("approval".to_string());
                r
            })
            .await
            .unwrap();
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(!handle.is_finished());
        svc.resolve_request(&created.request_id, None).await.unwrap();
        svc.cancel_request(&other.request_id, None).await.unwrap();
        let _ = tokio::time::timeout(Duration::from_secs(5), handle).await;
    }

    #[tokio::test]
    async fn new_session_adopts_by_id_and_by_list() {
        let clock = FakeClock::default();
        let store: Arc<dyn HumanHelpStore> = Arc::new(MemoryHumanHelpStore::new());
        let svc_a = make_service(&clock, store.clone());
        let mut req = create(&svc_a, 1378, "Sign in");
        req.origin_session_id = Some("sess-A".to_string());
        let created = svc_a.create_request(req).await.unwrap();

        let svc_b = make_service(&clock, store);
        assert_eq!(
            svc_b.poll_request(&created.request_id).await.unwrap().status,
            "waiting"
        );
        let listed = svc_b.list_requests(&ListHumanHelpFilter {
            status: Some("waiting".to_string()),
            ..ListHumanHelpFilter::new()
        });
        assert_eq!(listed.requests[0].request_id, created.request_id);
        assert_eq!(
            svc_b.resolve_request(&created.request_id, None).await.unwrap().status,
            "resolved"
        );
        assert_eq!(
            svc_a.poll_request(&created.request_id).await.unwrap().status,
            "resolved"
        );
    }

    #[tokio::test]
    async fn json_store_survives_restart_and_expires_on_boot() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("human-help.json");
        let clock = FakeClock::default();
        let transport: Arc<dyn PageTransport> = Arc::new(FakePageTransport::new(HashMap::from([(
            1378,
            page(),
        )])));
        let svc = HumanHelpService::with_parts(
            Arc::new(JsonFileHumanHelpStore::new(path.clone())),
            Arc::new(clock.clone()),
            Some(transport.clone()),
            Arc::new(SequentialIds::new()),
            DEFAULT_TTL_MS,
        );
        let mut req = create(&svc, 1378, "Sign in");
        req.ttl_ms = Some(60_000);
        let created = svc.create_request(req).await.unwrap();
        clock.advance_ms(120_000);
        let svc2 = HumanHelpService::with_parts(
            Arc::new(JsonFileHumanHelpStore::new(path)),
            Arc::new(clock.clone()),
            Some(transport),
            Arc::new(SequentialIds::new()),
            DEFAULT_TTL_MS,
        );
        let view = svc2.poll_request(&created.request_id).await.unwrap();
        assert_eq!(view.status, "expired");
        assert_eq!(view.page_id, 1378);
    }

    #[tokio::test]
    async fn legacy_statuses_still_emitted() {
        let (svc, _) = make();
        let created = svc.create_request(create(&svc, 1378, "Sign in")).await.unwrap();
        assert_eq!(
            svc.cancel_request(&created.request_id, None).await.unwrap().status,
            "cancelled"
        );
        let again = svc
            .create_request(create(&svc, 1378, "Sign in again"))
            .await
            .unwrap();
        assert_eq!(again.status, "waiting");
    }

    #[tokio::test]
    async fn no_open_request_legacy_message() {
        let (svc, _) = make();
        let error = svc
            .await_request(None, 0, Some("sess-nobody"))
            .await
            .unwrap_err();
        assert_eq!(error.code, "no_open_request");
        assert!(error.message.contains("No open human-help request is waiting"), "{}", error.message);
    }

    #[tokio::test]
    async fn legacy_session_fallback_adopts_sole_pending() {
        let (svc, _) = make();
        let mut req = create(&svc, 1378, "Sign in");
        req.origin_session_id = Some("sess-A".to_string());
        svc.create_request(req).await.unwrap();
        let view = svc.await_request(None, 0, Some("sess-A")).await.unwrap();
        assert_eq!(view.status, "waiting");
    }

    #[tokio::test]
    async fn unknown_request_is_typed_error() {
        let (svc, _) = make();
        let error = svc.poll_request("hh_doesnotexist").await.unwrap_err();
        assert_eq!(error.code, "request_not_found");
    }

    #[tokio::test]
    async fn validation() {
        let (svc, _) = make();
        assert_eq!(
            svc.create_request(create(&svc, 0, "x")).await.unwrap_err().code,
            "invalid_input"
        );
        assert_eq!(
            svc.create_request(create(&svc, 1378, "  ")).await.unwrap_err().code,
            "invalid_input"
        );
        let mut bad_kind = create(&svc, 1378, "x");
        bad_kind.kind = Some("bogus".to_string());
        assert_eq!(
            svc.create_request(bad_kind).await.unwrap_err().code,
            "invalid_input"
        );
        assert_eq!(
            svc.create_request(create(&svc, 9999, "x")).await.unwrap_err().code,
            "page_not_found"
        );
    }

    #[tokio::test]
    async fn dedupe_and_supersede_same_page() {
        let (svc, _) = make();
        let first = svc.create_request(create(&svc, 1378, "Sign in")).await.unwrap();
        let again = svc
            .create_request(create(&svc, 1378, "Sign in (retry)"))
            .await
            .unwrap();
        assert!(again.deduplicated);
        assert_eq!(again.request_id, first.request_id);
        let mut forced_req = create(&svc, 1378, "Sign in (forced)");
        forced_req.supersede = true;
        let forced = svc.create_request(forced_req).await.unwrap();
        assert_ne!(forced.request_id, first.request_id);
        assert_eq!(
            svc.poll_request(&first.request_id).await.unwrap().status,
            "superseded"
        );
    }
}
