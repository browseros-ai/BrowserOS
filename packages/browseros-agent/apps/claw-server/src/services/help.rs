//! Registry of human-help requests, keyed by durable request id.
//!
//! Issue 8 port: the pre-fix registry was an in-memory
//! `HashMap<SessionId, HelpEntry>` — one entry per session, session-keyed
//! waits (a new session could not adopt a pending request), no list/poll
//! operation, and no logging. Records now live in the durable engine from
//! `neo-takeover` (`HumanHelpService`: shared store, lazy expiry, `hh_…`
//! ids, re-read-authoritative), keyed by request id. This adapter keeps the
//! legacy session-keyed surface (`open`/`get`/`resolve`/`wait_chunk`/
//! `snapshot`) working for existing callers and tests, adds id-keyed
//! create/poll/list/resolve/cancel, and emits `tracing` on every lifecycle
//! transition (create, dedupe, supersede, resolve, cancel, expire).
//!
//! Legacy consumption semantics are preserved on the live surface: when a
//! wait consumes a terminal outcome the live entry is removed (so
//! `get(session)` returns `None`), while the durable record remains
//! pollable/listable by id. The cockpit snapshot is a pure read that hides
//! non-pending records without removing them, so a poll between bounded
//! wait calls can never drop a hand-back note or mask a timeout.

use crate::ids::SessionId;
use claw_api::models::{HelpRequest, HelpRequestKind};
use neo_takeover::human_help::{
    CreateHumanHelpRequest, HumanHelpClock, HumanHelpError, HumanHelpList, HumanHelpRecord,
    HumanHelpService, HumanHelpStore, HumanHelpView, ListHumanHelpFilter, MemoryHumanHelpStore,
    StoredStatus, SystemClock, UuidIds,
};
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex as StdMutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::sync::{Mutex, Notify, watch};

/// What the agent said when it opened the request, plus the tab it was blocked on, captured at
/// request time so takeover targets the exact page even if the agent has several tabs open.
pub struct HelpOpenParams {
    pub request_id: String,
    pub reason: String,
    pub details: Option<String>,
    pub resume_hint: Option<String>,
    pub kind: Option<HelpRequestKind>,
    pub browser_tab_id: Option<i64>,
    pub url: Option<String>,
    pub title: Option<String>,
    /// Logical page id, when the caller knows it (enables page de-duplication).
    pub page_id: Option<i64>,
    /// Request deadline in ms; `None` uses the registry cap.
    pub ttl_ms: Option<i64>,
    /// Replace a pending request for the same page instead of returning it.
    pub supersede: bool,
}

/// Parameters for [`HelpRegistry::create_new`] (the id-keyed create path).
pub struct HelpCreateParams {
    /// Logical page id the agent named (≥1; already validated upstream).
    pub page_id: i64,
    /// Native browser tab id pinned at request time.
    pub browser_tab_id: Option<i64>,
    /// Page url captured at request time.
    pub url: Option<String>,
    /// Page title captured at request time.
    pub title: Option<String>,
    /// What the human is asked to do.
    pub reason: String,
    /// Optional extra context for the human.
    pub details: Option<String>,
    /// What the agent will do after hand-back.
    pub resume_hint: Option<String>,
    /// Help kind, when given.
    pub kind: Option<HelpRequestKind>,
    /// Request deadline in ms; `None` uses the registry cap.
    pub ttl_ms: Option<i64>,
    /// Replace a pending request for the same page instead of returning it.
    pub supersede: bool,
}

/// Outcome of [`HelpRegistry::create_new`]: the live entry, its view, and
/// whether an already-pending request for the page was returned instead.
pub struct HelpCreateOutcome {
    /// The live wait handle for the (possibly de-duplicated) request.
    pub entry: Arc<HelpEntry>,
    /// The request view at return time.
    pub view: HumanHelpView,
}

/// The outcome the agent observes after waiting a chunk.
#[derive(Debug, PartialEq, Eq)]
pub enum HelpWaitOutcome {
    Resolved {
        note: Option<String>,
    },
    Waiting {
        elapsed_seconds: i64,
    },
    /// A hard cancel (cockpit Stop or session teardown): the request is discarded.
    Cancelled,
    /// This wait call was cancelled by the client (its own timeout or a disconnect). The request
    /// is preserved so the agent's next call reattaches instead of losing the request.
    Interrupted,
    /// The request deadline passed unanswered (wire: `expired` with
    /// `legacyStatus: "timed_out"`; see `neo_takeover::human_help`).
    TimedOut,
}

pub struct HelpEntry {
    request_id: String,
    reason: String,
    details: Option<String>,
    resume_hint: Option<String>,
    kind: Option<HelpRequestKind>,
    browser_tab_id: Option<i64>,
    page_id: Option<i64>,
    url: Option<String>,
    title: Option<String>,
    requested_at_ms: i64,
    deadline_at_ms: i64,
    session: SessionId,
    resolved: AtomicBool,
    cancelled: AtomicBool,
    note: StdMutex<Option<String>>,
    notify: Notify,
}

impl HelpEntry {
    pub fn request_id(&self) -> &str {
        &self.request_id
    }

    /// The original native tab stays available after resolution so an MCP wait
    /// reply can identify the same tab even when the cockpit no longer shows it.
    #[must_use]
    pub fn browser_tab_id(&self) -> Option<i64> {
        self.browser_tab_id
    }

    /// The logical page id the agent named, when known.
    #[must_use]
    pub fn page_id(&self) -> Option<i64> {
        self.page_id
    }

    /// Creation time in ms (per the registry clock).
    #[must_use]
    pub fn created_at_ms(&self) -> i64 {
        self.requested_at_ms
    }

    /// Deadline time in ms (per the registry clock).
    #[must_use]
    pub fn deadline_at_ms(&self) -> i64 {
        self.deadline_at_ms
    }

    fn mark_resolved(&self, note: Option<String>) {
        if let Ok(mut slot) = self.note.lock() {
            *slot = note;
        }
        self.resolved.store(true, Ordering::Release);
        self.notify.notify_waiters();
    }

    fn mark_cancelled(&self) {
        self.cancelled.store(true, Ordering::Release);
        self.notify.notify_waiters();
    }

    fn take_note(&self) -> Option<String> {
        self.note.lock().ok().and_then(|slot| slot.clone())
    }
}

fn kind_from_string(value: &str) -> Option<HelpRequestKind> {
    match value {
        "login" => Some(HelpRequestKind::Login),
        "captcha" => Some(HelpRequestKind::Captcha),
        "approval" => Some(HelpRequestKind::Approval),
        "other" => Some(HelpRequestKind::Other),
        _ => None,
    }
}

fn kind_to_string(kind: HelpRequestKind) -> String {
    kind.to_string()
}

pub struct HelpRegistry {
    max_wait: Duration,
    engine: Arc<HumanHelpService>,
    clock: Arc<dyn HumanHelpClock>,
    live: Mutex<HashMap<String, Arc<HelpEntry>>>,
    by_session: Mutex<HashMap<SessionId, String>>,
    /// Bumped whenever what the cockpit would show changes, so a listener can re-read instead of
    /// polling: a request opened, resolved, removed, or reaching its cap.
    changes: Arc<watch::Sender<u64>>,
}

impl HelpRegistry {
    /// An in-memory registry under the system clock (ids still durable
    /// across sessions for the process lifetime).
    #[must_use]
    pub fn new(max_wait: Duration) -> Self {
        Self::with_parts(
            max_wait,
            Arc::new(MemoryHumanHelpStore::new()),
            Arc::new(SystemClock),
        )
    }

    /// A registry over an explicit store/clock (production wires the
    /// atomic-JSON file store in `app.rs`; tests wire a fake clock).
    #[must_use]
    pub fn with_parts(
        max_wait: Duration,
        store: Arc<dyn HumanHelpStore>,
        clock: Arc<dyn HumanHelpClock>,
    ) -> Self {
        let default_ttl_ms = i64::try_from(max_wait.as_millis()).unwrap_or(i64::MAX);
        let engine = Arc::new(HumanHelpService::with_parts(
            store,
            clock.clone(),
            None,
            Arc::new(UuidIds),
            default_ttl_ms,
        ));
        Self {
            max_wait,
            engine,
            clock,
            live: Mutex::new(HashMap::new()),
            by_session: Mutex::new(HashMap::new()),
            changes: Arc::new(watch::Sender::new(0)),
        }
    }

    /// A receiver whose value changes whenever the open help requests may have changed.
    #[must_use]
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.changes.subscribe()
    }

    fn announce_change(&self) {
        self.changes
            .send_modify(|version| *version = version.wrapping_add(1));
    }

    #[must_use]
    pub fn max_wait(&self) -> Duration {
        self.max_wait
    }

    fn entry_from_record(
        session: &SessionId,
        record: &HumanHelpRecord,
    ) -> Arc<HelpEntry> {
        Arc::new(HelpEntry {
            request_id: record.request_id.clone(),
            reason: record.reason.clone(),
            details: record.details.clone(),
            resume_hint: record.resume_hint.clone(),
            kind: record.kind.as_deref().and_then(kind_from_string),
            browser_tab_id: record.browser_tab_id,
            page_id: (record.page_id >= 1).then_some(record.page_id),
            url: record.url.clone(),
            title: record.title.clone(),
            requested_at_ms: record.created_at_ms,
            deadline_at_ms: record.deadline_at_ms,
            session: session.clone(),
            resolved: AtomicBool::new(record.status == StoredStatus::Resolved),
            cancelled: AtomicBool::new(record.status == StoredStatus::Cancelled),
            note: StdMutex::new(record.resolution_note.clone()),
            notify: Notify::new(),
        })
    }

    /// Register (or fetch) the live handle for a record and bind it to a
    /// session for the legacy session-keyed surface.
    async fn ensure_live(
        &self,
        session: &SessionId,
        record: &HumanHelpRecord,
    ) -> Arc<HelpEntry> {
        let mut live = self.live.lock().await;
        if let Some(existing) = live.get(&record.request_id) {
            let existing = existing.clone();
            drop(live);
            self.by_session
                .lock()
                .await
                .insert(session.clone(), record.request_id.clone());
            return existing;
        }
        let entry = Self::entry_from_record(session, record);
        live.insert(record.request_id.clone(), entry.clone());
        drop(live);
        self.by_session
            .lock()
            .await
            .insert(session.clone(), record.request_id.clone());
        entry
    }

    async fn live_entry(&self, request_id: &str) -> Option<Arc<HelpEntry>> {
        self.live.lock().await.get(request_id).cloned()
    }

    /// Drop live handles whose durable record is terminal-consumed,
    /// expired/cancelled/superseded, or gone. The records themselves stay
    /// pollable/listable by id.
    async fn prune_live(&self) {
        let ids: Vec<String> = self.live.lock().await.keys().cloned().collect();
        for id in ids {
            let keep = match self.engine.record_by_id(&id) {
                Some(record) => {
                    matches!(record.status, StoredStatus::Pending | StoredStatus::Resolved)
                        && !record.consumed
                }
                None => false,
            };
            if !keep {
                self.live.lock().await.remove(&id);
                let mut by_session = self.by_session.lock().await;
                by_session.retain(|_, bound| bound != &id);
            }
        }
    }

    fn spawn_expiry_announcer(&self, entry: &Arc<HelpEntry>) {
        let remaining_ms = entry.deadline_at_ms - self.clock.now_ms();
        if remaining_ms <= 0 {
            return;
        }
        let engine = self.engine.clone();
        let changes = self.changes.clone();
        let request_id = entry.request_id.clone();
        let page_id = entry.page_id.unwrap_or(0);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(u64::try_from(remaining_ms).unwrap_or(u64::MAX))).await;
            // Touching through the engine expires the record (and logs it);
            // listeners re-read and drop the cockpit projection.
            let _ = engine.list_requests(&ListHumanHelpFilter {
                limit: 0,
                ..ListHumanHelpFilter::default()
            });
            tracing::warn!(
                request_id = %request_id,
                page_id,
                "human-help request reached its deadline"
            );
            changes.send_modify(|version| *version = version.wrapping_add(1));
        });
    }

    /// Open a request, or return the existing pending one for this session so a re-call
    /// reattaches without resetting the waiting timer (legacy surface).
    pub async fn open(&self, session: &SessionId, params: HelpOpenParams) -> Arc<HelpEntry> {
        self.prune_live().await;
        let bound_id = self.by_session.lock().await.get(session).cloned();
        if let Some(existing_id) = bound_id
            && let Some(existing) = self.live_entry(&existing_id).await
            && !existing.resolved.load(Ordering::Acquire)
            && !existing.cancelled.load(Ordering::Acquire)
        {
            tracing::debug!(
                request_id = %existing.request_id,
                "human-help open reattached to the session's pending request"
            );
            return existing;
        }
        let request = CreateHumanHelpRequest {
            page_id: params.page_id.unwrap_or(0),
            browser_tab_id: params.browser_tab_id,
            url: params.url.clone(),
            title: params.title.clone(),
            reason: params.reason.clone(),
            details: params.details.clone(),
            resume_hint: params.resume_hint.clone(),
            kind: params.kind.map(kind_to_string),
            ttl_ms: params.ttl_ms,
            wait_ms: 0,
            supersede: params.supersede,
            origin_session_id: Some(session.as_str().to_string()),
            request_id: Some(params.request_id.clone()),
        };
        match self.engine.create_request(request).await {
            Ok(view) => {
                let Some(record) = self.engine.record_by_id(&view.request_id) else {
                    tracing::warn!(request_id = %view.request_id, "human-help record vanished after create; live-only fallback");
                    let entry = self.live_only_entry(session, &params);
                    self.live.lock().await.insert(entry.request_id.clone(), entry.clone());
                    self.by_session.lock().await.insert(session.clone(), entry.request_id.clone());
                    return entry;
                };
                let entry = self.ensure_live(session, &record).await;
                if !view.deduplicated {
                    self.announce_change();
                    self.spawn_expiry_announcer(&entry);
                }
                entry
            }
            Err(error) => {
                // Legacy `open` is infallible: the MCP layer validates
                // before calling. Never strand a waiter on an engine error.
                tracing::warn!(%error, "human-help open fell back to a live-only entry");
                let entry = self.live_only_entry(session, &params);
                self.live
                    .lock()
                    .await
                    .insert(entry.request_id.clone(), entry.clone());
                self.by_session
                    .lock()
                    .await
                    .insert(session.clone(), entry.request_id.clone());
                self.announce_change();
                entry
            }
        }
    }

    fn live_only_entry(
        &self,
        session: &SessionId,
        params: &HelpOpenParams,
    ) -> Arc<HelpEntry> {
        let now = self.clock.now_ms();
        let ttl_ms = params
            .ttl_ms
            .unwrap_or_else(|| i64::try_from(self.max_wait.as_millis()).unwrap_or(i64::MAX));
        Arc::new(HelpEntry {
            request_id: params.request_id.clone(),
            reason: params.reason.clone(),
            details: params.details.clone(),
            resume_hint: params.resume_hint.clone(),
            kind: params.kind,
            browser_tab_id: params.browser_tab_id,
            page_id: params.page_id,
            url: params.url.clone(),
            title: params.title.clone(),
            requested_at_ms: now,
            deadline_at_ms: now + ttl_ms,
            session: session.clone(),
            resolved: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
            note: StdMutex::new(None),
            notify: Notify::new(),
        })
    }

    /// Id-keyed create (the ported `request_human_help` semantics): mints a
    /// durable `hh_…` id, de-duplicates by page unless `supersede`, and
    /// returns immediately — bounded waiting is the caller's chunk choice.
    pub async fn create_new(
        &self,
        session: &SessionId,
        params: HelpCreateParams,
    ) -> Result<HelpCreateOutcome, HumanHelpError> {
        self.prune_live().await;
        let request = CreateHumanHelpRequest {
            page_id: params.page_id,
            browser_tab_id: params.browser_tab_id,
            url: params.url,
            title: params.title,
            reason: params.reason,
            details: params.details,
            resume_hint: params.resume_hint,
            kind: params.kind.map(kind_to_string),
            ttl_ms: params.ttl_ms,
            wait_ms: 0,
            supersede: params.supersede,
            origin_session_id: Some(session.as_str().to_string()),
            request_id: None,
        };
        let view = self.engine.create_request(request).await?;
        let Some(record) = self.engine.record_by_id(&view.request_id) else {
            return Err(HumanHelpError::request_not_found(&view.request_id));
        };
        let entry = self.ensure_live(session, &record).await;
        if !view.deduplicated {
            self.announce_change();
            self.spawn_expiry_announcer(&entry);
        }
        Ok(HelpCreateOutcome { entry, view })
    }

    /// The live entry for a session's unconsumed pending/resolved request.
    pub async fn get(&self, session: &SessionId) -> Option<Arc<HelpEntry>> {
        self.prune_live().await;
        let id = self.by_session.lock().await.get(session).cloned()?;
        self.live_entry(&id).await
    }

    /// The live entry for a request id, materialising one from the durable
    /// record when this process has no live handle (adoption by a new
    /// session). Terminal-consumed records return `None`.
    pub async fn get_by_id(&self, request_id: &str) -> Option<Arc<HelpEntry>> {
        if let Some(entry) = self.live_entry(request_id).await {
            return Some(entry);
        }
        let record = self.engine.record_by_id(request_id)?;
        if record.consumed
            || !matches!(
                record.status,
                StoredStatus::Pending | StoredStatus::Resolved
            )
        {
            return None;
        }
        let session = record
            .origin_session_id
            .clone()
            .map_or_else(|| SessionId::new(""), SessionId::new);
        Some(self.ensure_live(&session, &record).await)
    }

    /// Non-blocking view by request id (`poll_human_help`).
    pub async fn view_by_id(&self, request_id: &str) -> Result<HumanHelpView, HumanHelpError> {
        self.engine.poll_request(request_id).await
    }

    /// All request views, newest first (`list_human_help`).
    #[must_use]
    pub fn list_requests(&self, filter: &ListHumanHelpFilter) -> HumanHelpList {
        self.engine.list_requests(filter)
    }

    /// The sole pending view for a session (legacy await fallback), if any.
    #[must_use]
    pub fn pending_view_for_session(&self, session: &SessionId) -> Option<HumanHelpView> {
        let record = self.engine.pending_by_session(session.as_str())?;
        Some(self.engine.view_for_record(&record))
    }

    /// All pending views opened by a session (legacy fallback ambiguity check).
    #[must_use]
    pub fn pending_views_for_session(&self, session: &SessionId) -> Vec<HumanHelpView> {
        self.engine
            .list_requests(&ListHumanHelpFilter {
                status: Some("waiting".to_string()),
                origin_session_id: Some(session.as_str().to_string()),
                ..ListHumanHelpFilter::new()
            })
            .requests
    }

    /// Hand control back to a waiting agent by session (cockpit). Returns
    /// true when a pending request was resolved. Resolving at/after expiry
    /// is a no-op (returns false) — the deadline wins, never a false resume.
    pub async fn resolve(&self, session: &SessionId, note: Option<String>) -> bool {
        let Some(entry) = self.get(session).await else {
            return false;
        };
        let view = match self.resolve_by_id(entry.request_id(), note).await {
            Ok(view) => view,
            Err(error) => {
                tracing::warn!(%error, "human-help resolve by session failed");
                return false;
            }
        };
        view.status == "resolved"
    }

    /// Hand control back by request id (cockpit hand-back / adoption).
    pub async fn resolve_by_id(
        &self,
        request_id: &str,
        note: Option<String>,
    ) -> Result<HumanHelpView, HumanHelpError> {
        let view = self.engine.resolve_request(request_id, note).await?;
        if view.status == "resolved"
            && let Some(entry) = self.live_entry(request_id).await
            && !entry.resolved.load(Ordering::Acquire)
        {
            entry.mark_resolved(view.resolution_note.clone());
            self.announce_change();
        }
        Ok(view)
    }

    /// Cancel a pending request by id (stop / dismiss).
    pub async fn cancel_by_id(
        &self,
        request_id: &str,
        note: Option<String>,
    ) -> Result<HumanHelpView, HumanHelpError> {
        let view = self.engine.cancel_request(request_id, note).await?;
        if view.status == "cancelled"
            && let Some(entry) = self.live_entry(request_id).await
        {
            entry.mark_cancelled();
            self.announce_change();
        }
        Ok(view)
    }

    /// Consume a terminal record by id (legacy await semantics): the live
    /// handle and session binding drop, the record stays pollable by id.
    pub async fn consume_by_id(&self, request_id: &str) {
        self.engine.mark_consumed(request_id);
        self.live.lock().await.remove(request_id);
        let mut by_session = self.by_session.lock().await;
        by_session.retain(|_, bound| bound != request_id);
        drop(by_session);
        self.announce_change();
    }

    /// Remove the live entry only if it is still the one this waiter owns, so a stale waiter from
    /// an already-resolved request cannot delete a newer request. The durable
    /// record is marked consumed (legacy semantics) but stays pollable by id.
    async fn remove_if_current(&self, session: &SessionId, entry: &Arc<HelpEntry>) {
        let mut by_session = self.by_session.lock().await;
        let is_current = by_session
            .get(session)
            .is_some_and(|bound| bound == entry.request_id());
        if is_current {
            by_session.remove(session);
            drop(by_session);
            self.live.lock().await.remove(entry.request_id());
            self.engine.mark_consumed(entry.request_id());
            self.announce_change();
        }
    }

    /// The terminal outcome to hand the waiting agent if the request has resolved, expired,
    /// been cancelled/superseded, or outlived its deadline, consuming the live
    /// entry as it is handed out. `None` while still live.
    async fn terminal_state(
        &self,
        session: &SessionId,
        entry: &Arc<HelpEntry>,
    ) -> Option<HelpWaitOutcome> {
        if let Some(record) = self.engine.record_by_id(entry.request_id()) {
            match record.status {
                StoredStatus::Resolved => {
                    let note = record.resolution_note.clone();
                    self.remove_if_current(session, entry).await;
                    return Some(HelpWaitOutcome::Resolved { note });
                }
                StoredStatus::Expired => {
                    self.remove_if_current(session, entry).await;
                    return Some(HelpWaitOutcome::TimedOut);
                }
                StoredStatus::Cancelled | StoredStatus::Superseded => {
                    self.remove_if_current(session, entry).await;
                    return Some(HelpWaitOutcome::Cancelled);
                }
                StoredStatus::Pending => {}
            }
        }
        // Live-only fallback (an entry the engine does not know).
        if entry.resolved.load(Ordering::Acquire) {
            let note = entry.take_note();
            self.remove_if_current(session, entry).await;
            return Some(HelpWaitOutcome::Resolved { note });
        }
        if entry.cancelled.load(Ordering::Acquire) {
            self.remove_if_current(session, entry).await;
            return Some(HelpWaitOutcome::Cancelled);
        }
        if self.clock.now_ms() >= entry.deadline_at_ms {
            self.remove_if_current(session, entry).await;
            return Some(HelpWaitOutcome::TimedOut);
        }
        None
    }

    async fn wait_with_entry(
        &self,
        session: &SessionId,
        entry: &Arc<HelpEntry>,
        chunk: Duration,
        terminal_cancel: &tokio_util::sync::CancellationToken,
        call_cancel: &tokio_util::sync::CancellationToken,
    ) -> HelpWaitOutcome {
        if let Some(outcome) = self.terminal_state(session, entry).await {
            return outcome;
        }
        let waiting = || HelpWaitOutcome::Waiting {
            elapsed_seconds: (self.clock.now_ms() - entry.requested_at_ms).max(0) / 1000,
        };
        tokio::select! {
            () = entry.notify.notified() => {
                self.terminal_state(session, entry).await.unwrap_or_else(waiting)
            }
            () = terminal_cancel.cancelled() => {
                if let Ok(view) = self.engine.cancel_request(entry.request_id(), None).await
                    && view.status == "cancelled" {
                    entry.mark_cancelled();
                }
                self.remove_if_current(session, entry).await;
                HelpWaitOutcome::Cancelled
            }
            () = call_cancel.cancelled() => HelpWaitOutcome::Interrupted,
            () = tokio::time::sleep(chunk) => {
                self.terminal_state(session, entry).await.unwrap_or_else(waiting)
            }
        }
    }

    /// Wait up to `chunk` for this session's request to resolve. `terminal_cancel` (cockpit Stop or
    /// session teardown) discards the request; `call_cancel` (this wait call's own cancellation)
    /// leaves it in place so the agent's next call reattaches.
    pub async fn wait_chunk(
        &self,
        session: &SessionId,
        entry: &Arc<HelpEntry>,
        chunk: Duration,
        terminal_cancel: &tokio_util::sync::CancellationToken,
        call_cancel: &tokio_util::sync::CancellationToken,
    ) -> HelpWaitOutcome {
        self.wait_with_entry(session, entry, chunk, terminal_cancel, call_cancel)
            .await
    }

    /// Wait by request id (adoption): a terminal record returns its outcome
    /// immediately; a pending one waits on its live handle, whoever opened it.
    pub async fn wait_chunk_by_id(
        &self,
        request_id: &str,
        chunk: Duration,
        terminal_cancel: &tokio_util::sync::CancellationToken,
        call_cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<HelpWaitOutcome, HumanHelpError> {
        let record = self
            .engine
            .record_by_id(request_id)
            .ok_or_else(|| HumanHelpError::request_not_found(request_id))?;
        match record.status {
            StoredStatus::Resolved => {
                return Ok(HelpWaitOutcome::Resolved {
                    note: record.resolution_note.clone(),
                });
            }
            StoredStatus::Expired => return Ok(HelpWaitOutcome::TimedOut),
            StoredStatus::Cancelled | StoredStatus::Superseded => {
                return Ok(HelpWaitOutcome::Cancelled);
            }
            StoredStatus::Pending => {}
        }
        let Some(entry) = self.get_by_id(request_id).await else {
            return Ok(HelpWaitOutcome::Waiting {
                elapsed_seconds: (self.clock.now_ms() - record.created_at_ms).max(0) / 1000,
            });
        };
        let session = entry.session.clone();
        Ok(self
            .wait_with_entry(&session, &entry, chunk, terminal_cancel, call_cancel)
            .await)
    }

    /// Build the cockpit wire view for a session, or None when there is nothing to show. A pure
    /// read: a non-pending record is hidden but left in place for the agent's own wait call
    /// to consume, so a poll between wait calls cannot drop a hand-back note or mask a timeout.
    ///
    /// The tab pinned at request time wins; the `fallback_*` values (the poll-time most-active owned
    /// tab) only fill in when nothing was captured then, so takeover targets the blocked page even
    /// when the agent has several tabs open.
    pub async fn snapshot(
        &self,
        session: &SessionId,
        fallback_tab_id: Option<i64>,
        fallback_url: Option<String>,
        fallback_title: Option<String>,
    ) -> Option<HelpRequest> {
        let entry = self.get(session).await?;
        let record = self.engine.record_by_id(entry.request_id())?;
        if record.status != StoredStatus::Pending {
            return None;
        }
        let tab = entry.browser_tab_id.or(fallback_tab_id)?;
        let mut wire = HelpRequest::new(
            entry.request_id.clone(),
            entry.reason.clone(),
            tab,
            entry.requested_at_ms,
        );
        wire.details = entry.details.clone();
        wire.resume_hint = entry.resume_hint.clone();
        wire.kind = entry.kind;
        wire.url = entry.url.clone().or(fallback_url);
        wire.title = entry.title.clone().or(fallback_title);
        Some(wire)
    }
}



#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use neo_takeover::human_help::FakeClock;
    use tokio_util::sync::CancellationToken;

    #[tokio::test]
    async fn listeners_hear_open_resolve_and_removal() {
        let registry = HelpRegistry::new(Duration::from_secs(60));
        let session = SessionId::new("s1".to_string());
        let mut changes = registry.subscribe();
        let start = *changes.borrow_and_update();

        let entry = registry.open(&session, params("r1")).await;
        assert!(changes.has_changed().is_ok_and(|changed| changed));
        assert_eq!(*changes.borrow_and_update(), start + 1);

        assert!(registry.resolve(&session, None).await);
        assert_eq!(*changes.borrow_and_update(), start + 2);

        let outcome = wait(&registry, &session, &entry, Duration::from_millis(10)).await;
        assert_eq!(outcome, HelpWaitOutcome::Resolved { note: None });
        assert_eq!(*changes.borrow_and_update(), start + 3);
    }

    #[tokio::test(start_paused = true)]
    async fn listeners_hear_a_request_reach_its_cap() {
        let registry = HelpRegistry::new(Duration::from_secs(60));
        let session = SessionId::new("s1".to_string());
        let mut changes = registry.subscribe();
        registry.open(&session, params("r1")).await;
        changes.borrow_and_update();

        tokio::time::sleep(Duration::from_secs(61)).await;
        assert!(changes.has_changed().is_ok_and(|changed| changed));
    }

    fn params(id: &str) -> HelpOpenParams {
        HelpOpenParams {
            request_id: id.to_string(),
            reason: "Enter the code".to_string(),
            details: None,
            resume_hint: Some("resume at 15".to_string()),
            kind: Some(HelpRequestKind::Login),
            browser_tab_id: None,
            url: None,
            title: None,
            page_id: None,
            ttl_ms: None,
            supersede: false,
        }
    }

    /// Wait a chunk with neither cancel token armed, the common case in tests.
    async fn wait(
        registry: &HelpRegistry,
        session: &SessionId,
        entry: &Arc<HelpEntry>,
        chunk: Duration,
    ) -> HelpWaitOutcome {
        registry
            .wait_chunk(
                session,
                entry,
                chunk,
                &CancellationToken::new(),
                &CancellationToken::new(),
            )
            .await
    }

    #[tokio::test]
    async fn open_reattaches_without_resetting_the_request() {
        let registry = HelpRegistry::new(Duration::from_secs(60));
        let session = SessionId::new("s1");
        let first = registry.open(&session, params("req-1")).await;
        let second = registry.open(&session, params("req-2")).await;
        assert_eq!(first.request_id(), "req-1");
        assert_eq!(second.request_id(), "req-1");
    }

    #[tokio::test]
    async fn resolve_makes_the_wait_return_resolved_with_the_note() {
        let registry = HelpRegistry::new(Duration::from_secs(60));
        let session = SessionId::new("s1");
        let entry = registry.open(&session, params("req-1")).await;
        assert!(
            registry
                .resolve(&session, Some("2fa done".to_string()))
                .await
        );
        let outcome = wait(&registry, &session, &entry, Duration::from_secs(1)).await;
        assert_eq!(
            outcome,
            HelpWaitOutcome::Resolved {
                note: Some("2fa done".to_string())
            }
        );
        assert!(registry.get(&session).await.is_none());
    }

    #[tokio::test]
    async fn chunk_returns_waiting_and_keeps_the_entry() {
        let registry = HelpRegistry::new(Duration::from_secs(60));
        let session = SessionId::new("s1");
        let entry = registry.open(&session, params("req-1")).await;
        let outcome = wait(&registry, &session, &entry, Duration::from_millis(20)).await;
        assert!(matches!(outcome, HelpWaitOutcome::Waiting { .. }));
        assert!(registry.get(&session).await.is_some());
    }

    #[tokio::test]
    async fn terminal_cancel_returns_cancelled_and_clears_the_entry() {
        let registry = HelpRegistry::new(Duration::from_secs(60));
        let session = SessionId::new("s1");
        let entry = registry.open(&session, params("req-1")).await;
        let terminal = CancellationToken::new();
        terminal.cancel();
        let outcome = registry
            .wait_chunk(
                &session,
                &entry,
                Duration::from_secs(1),
                &terminal,
                &CancellationToken::new(),
            )
            .await;
        assert_eq!(outcome, HelpWaitOutcome::Cancelled);
        assert!(registry.get(&session).await.is_none());
    }

    #[tokio::test]
    async fn per_call_cancel_interrupts_but_keeps_the_request() {
        let registry = HelpRegistry::new(Duration::from_secs(60));
        let session = SessionId::new("s1");
        let entry = registry.open(&session, params("req-1")).await;
        let call = CancellationToken::new();
        call.cancel();
        let outcome = registry
            .wait_chunk(
                &session,
                &entry,
                Duration::from_secs(1),
                &CancellationToken::new(),
                &call,
            )
            .await;
        assert_eq!(outcome, HelpWaitOutcome::Interrupted);
        // The request survives so the agent's next call reattaches.
        assert!(registry.get(&session).await.is_some());
    }

    #[tokio::test]
    async fn chunk_past_the_cap_times_out_and_clears_the_entry() {
        let registry = HelpRegistry::new(Duration::from_millis(1));
        let session = SessionId::new("s1");
        let entry = registry.open(&session, params("req-1")).await;
        tokio::time::sleep(Duration::from_millis(5)).await;
        let outcome = wait(&registry, &session, &entry, Duration::from_millis(5)).await;
        assert_eq!(outcome, HelpWaitOutcome::TimedOut);
        assert!(registry.get(&session).await.is_none());
    }

    #[tokio::test]
    async fn a_stale_waiter_does_not_delete_a_newer_request() {
        let registry = HelpRegistry::new(Duration::from_secs(60));
        let session = SessionId::new("s1");
        let first = registry.open(&session, params("req-1")).await;
        // First request is resolved and consumed by its waiter, which removes it.
        registry.resolve(&session, None).await;
        wait(&registry, &session, &first, Duration::from_secs(1)).await;
        // A new request opens for the same session.
        let second = registry.open(&session, params("req-2")).await;
        assert_eq!(second.request_id(), "req-2");
        // A late cleanup from the first waiter must not delete the second.
        registry.remove_if_current(&session, &first).await;
        let Some(current) = registry.get(&session).await else {
            panic!("the newer request must survive");
        };
        assert_eq!(current.request_id(), "req-2");
    }

    #[tokio::test]
    async fn snapshot_shows_then_hides_without_removing_for_the_agent() {
        let registry = HelpRegistry::new(Duration::from_secs(60));
        let session = SessionId::new("s1");
        registry.open(&session, params("req-1")).await;
        let Some(wire) = registry
            .snapshot(&session, Some(42), Some("https://x".to_string()), None)
            .await
        else {
            panic!("a pending request");
        };
        assert_eq!(wire.browser_tab_id, 42);
        assert_eq!(wire.resume_hint.as_deref(), Some("resume at 15"));
        // No owned tab to take over -> nothing to show, entry untouched.
        assert!(
            registry
                .snapshot(&session, None, None, None)
                .await
                .is_none()
        );
        // Resolved -> hidden from the cockpit but kept so the agent's wait consumes the note.
        registry
            .resolve(&session, Some("2fa done".to_string()))
            .await;
        assert!(
            registry
                .snapshot(&session, Some(42), None, None)
                .await
                .is_none()
        );
        assert!(registry.get(&session).await.is_some());
    }

    #[tokio::test]
    async fn snapshot_prefers_the_tab_pinned_at_request_time() {
        let registry = HelpRegistry::new(Duration::from_secs(60));
        let session = SessionId::new("s1");
        let mut pinned = params("req-1");
        pinned.browser_tab_id = Some(7);
        pinned.url = Some("https://blocked".to_string());
        registry.open(&session, pinned).await;
        // The poll-time fallback points at a different, more-active tab; the pinned tab wins.
        let Some(wire) = registry
            .snapshot(&session, Some(42), Some("https://other".to_string()), None)
            .await
        else {
            panic!("a pending request");
        };
        assert_eq!(wire.browser_tab_id, 7);
        assert_eq!(wire.url.as_deref(), Some("https://blocked"));
    }

    #[tokio::test]
    async fn open_sweeps_orphaned_entries_past_the_cap() {
        let registry = HelpRegistry::new(Duration::from_millis(1));
        let orphan = SessionId::new("ended");
        registry.open(&orphan, params("req-1")).await;
        tokio::time::sleep(Duration::from_millis(5)).await;
        // A later request from any session is the independent expiry path that clears the orphan.
        registry
            .open(&SessionId::new("fresh"), params("req-2"))
            .await;
        assert!(registry.get(&orphan).await.is_none());
    }

    fn create_params(page_id: i64) -> HelpCreateParams {
        HelpCreateParams {
            page_id,
            browser_tab_id: Some(1413057993),
            url: Some("https://vault.bitwarden.com/#/login".to_string()),
            title: Some("Bitwarden".to_string()),
            reason: "Sign in".to_string(),
            details: None,
            resume_hint: None,
            kind: Some(HelpRequestKind::Login),
            ttl_ms: None,
            supersede: false,
        }
    }

    #[tokio::test]
    async fn by_id_poll_and_list_survive_legacy_consumption() {
        let registry = HelpRegistry::new(Duration::from_secs(60));
        let session = SessionId::new("s1");
        let outcome = registry
            .create_new(&session, create_params(1378))
            .await
            .unwrap();
        assert!(outcome.view.request_id.starts_with("hh_"), "{}", outcome.view.request_id);
        assert_eq!(outcome.view.status, "waiting");

        registry
            .resolve_by_id(outcome.entry.request_id(), Some("sold".to_string()))
            .await
            .unwrap();
        let waited = wait(&registry, &session, &outcome.entry, Duration::from_secs(1)).await;
        assert_eq!(
            waited,
            HelpWaitOutcome::Resolved {
                note: Some("sold".to_string())
            }
        );
        // Legacy consumption cleared the session surface...
        assert!(registry.get(&session).await.is_none());
        // ...but the durable record is still pollable/listable by id.
        let view = registry
            .view_by_id(outcome.entry.request_id())
            .await
            .unwrap();
        assert_eq!(view.status, "resolved");
        assert_eq!(view.resolution_note.as_deref(), Some("sold"));
        let listing = registry.list_requests(&ListHumanHelpFilter::new());
        assert_eq!(listing.counts.get("resolved"), Some(&1));
    }

    #[tokio::test]
    async fn resolve_by_id_after_expiry_stays_expired() {
        let clock = FakeClock::default();
        let registry = HelpRegistry::with_parts(
            Duration::from_secs(60),
            Arc::new(MemoryHumanHelpStore::new()),
            Arc::new(clock.clone()),
        );
        let session = SessionId::new("s1");
        let mut params = create_params(1378);
        params.ttl_ms = Some(5_000);
        let outcome = registry.create_new(&session, params).await.unwrap();
        clock.advance_ms(6_000);
        let view = registry
            .resolve_by_id(outcome.entry.request_id(), Some("too late".to_string()))
            .await
            .unwrap();
        assert_eq!(view.status, "expired");
        assert_eq!(view.legacy_status.as_deref(), Some("timed_out"));
        assert_eq!(view.page_id, 1378);
        let waited = wait(&registry, &session, &outcome.entry, Duration::from_millis(5)).await;
        assert_eq!(waited, HelpWaitOutcome::TimedOut);
    }

    #[tokio::test]
    async fn dedupe_by_page_across_sessions_and_supersede() {
        let registry = HelpRegistry::new(Duration::from_secs(60));
        let first = registry
            .create_new(&SessionId::new("a"), create_params(1378))
            .await
            .unwrap();
        let again = registry
            .create_new(&SessionId::new("b"), create_params(1378))
            .await
            .unwrap();
        assert!(again.view.deduplicated);
        assert_eq!(again.view.request_id, first.view.request_id);

        let mut forced = create_params(1378);
        forced.supersede = true;
        let replaced = registry
            .create_new(&SessionId::new("b"), forced)
            .await
            .unwrap();
        assert_ne!(replaced.view.request_id, first.view.request_id);
        assert_eq!(
            registry
                .view_by_id(first.view.request_id.as_str())
                .await
                .unwrap()
                .status,
            "superseded"
        );
    }

    #[tokio::test]
    async fn session_fallback_finds_sole_pending() {
        let registry = HelpRegistry::new(Duration::from_secs(60));
        let outcome = registry
            .create_new(&SessionId::new("owner"), create_params(1378))
            .await
            .unwrap();
        let view = registry
            .pending_view_for_session(&SessionId::new("owner"))
            .unwrap();
        assert_eq!(view.request_id, outcome.view.request_id);
        assert!(registry
            .pending_view_for_session(&SessionId::new("stranger"))
            .is_none());
    }
}
