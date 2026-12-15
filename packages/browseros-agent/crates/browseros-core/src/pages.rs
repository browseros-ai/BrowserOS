use crate::{
    BrowserContextId, BrowserProfileId, CoreError, PageId, ProtocolSession, SessionId, TabId,
    TargetError, TargetId, WindowId,
    connection::{CdpConnection, EXCLUDED_URL_PREFIXES, EpochGuard},
    open_gate::{GatePermit, OpenGate},
    profiles::ProfileMeta,
    target::PageAdmission,
    timeouts,
};
use browseros_cdp::{browser, target};
use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
use tokio::{sync::Mutex, time::sleep};
use tracing::warn;

pub type OnSessionAttached = Arc<
    dyn Fn(ProtocolSession, PageId, SessionId) -> BoxFuture<'static, Result<(), CoreError>>
        + Send
        + Sync,
>;
/// A page removed from the cache, with its native tab and target captured before removal.
/// The hook runs after the cache lock is released. Its captured target lets consumers
/// distinguish a delayed detach from a replacement binding on the same tab.
pub type OnPageDetached = Arc<dyn Fn(PageId, TabId, TargetId) + Send + Sync>;

/// Deferred notifications and destruction after cache removal releases its lock.
pub type AfterPageRemoved = Box<dyn FnOnce() + Send>;
/// Retires consumer bookkeeping atomically with cache removal. Called under the cache lock,
/// so it must not re-enter the cache or perform blocking work. Return notifications and
/// destruction as deferred work, which runs after unlocking and before on_page_detached.
pub type OnPageRemoved = Arc<dyn Fn(&PageInfo) -> AfterPageRemoved + Send + Sync>;

#[derive(Clone, Default)]
pub struct PageManagerHooks {
    pub on_session_attached: Option<OnSessionAttached>,
    pub on_page_detached: Option<OnPageDetached>,
    pub on_page_removed: Option<OnPageRemoved>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PageInfo {
    pub page_id: PageId,
    pub target_id: TargetId,
    pub tab_id: TabId,
    pub url: String,
    pub title: String,
    pub is_active: bool,
    pub is_loading: bool,
    pub load_progress: f64,
    pub is_pinned: bool,
    pub window_id: Option<WindowId>,
    pub index: Option<i64>,
    pub group_id: Option<String>,
    pub browser_profile_id: Option<BrowserProfileId>,
    pub live_browser_context_id: Option<BrowserContextId>,
}

impl PageInfo {
    /// Native target and ownership distinguish an incarnation from a reusable PageId.
    /// Readiness/navigation may update presentation fields without changing this identity.
    pub(crate) fn same_incarnation(&self, other: &Self) -> bool {
        self.page_id == other.page_id
            && self.target_id == other.target_id
            && self.tab_id == other.tab_id
            && self.window_id == other.window_id
            && self.browser_profile_id == other.browser_profile_id
            && self.live_browser_context_id == other.live_browser_context_id
    }

    /// The stable native identity of a tab: the target and tab a creation returned.
    /// Window/profile/context are placement and admission metadata, rechecked by the
    /// owning view's scope (`with_expected_created_page`, `admit_page`) on later calls;
    /// different native replies for the same tab (createTab, getTabInfo, a concurrent
    /// listing) can report them with different completeness. Creation-local checks
    /// that ask "is the registry entry still the tab this call created?" must key on
    /// this identity, or a listing that rewrites the entry with a less complete reply
    /// fails the creation with `PageTargetChanged` although ownership never changed.
    /// A different target or tab is a genuine replacement and still fails there.
    pub(crate) fn same_tab_incarnation(&self, other: &Self) -> bool {
        self.page_id == other.page_id
            && self.target_id == other.target_id
            && self.tab_id == other.tab_id
    }
}

/// Identity authority taken from the native create reply, before registration/readiness can
/// await. Views retain this receipt separately from the globally reconciled page inventory.
#[derive(Clone)]
pub(crate) struct PageCreation {
    pub(crate) original: PageInfo,
    pub(crate) guard: EpochGuard,
}

#[derive(Debug, Clone)]
pub struct PageSession {
    pub target_id: TargetId,
    pub session_id: SessionId,
    pub session: ProtocolSession,
    pub url: String,
}

#[derive(Debug, Default)]
struct PageState {
    pages: HashMap<PageId, PageInfo>,
    sessions: HashMap<TargetId, SessionId>,
    // Pages the agent opened (via new_page), as opposed to tabs it adopted from a
    // list. Only these get focus emulation on attach, so an adopted user tab keeps
    // its real focus state (#2778).
    agent_created: HashSet<PageId>,
    /// The listing (see [`PageManager::listings`]) each page's entry is as fresh as: the one that
    /// last wrote it, or, for a page registered from core's own create reply, the last one
    /// started before that registration. A listing numbered at or below this may have been
    /// answered before the browser state the entry holds, so it neither prunes nor rewrites it.
    fresh_as_of: HashMap<PageId, u64>,
    /// When an `agent_created` entry was registered from its create reply. A listing
    /// that misses such an entry younger than [`timeouts::ARRIVAL_READY_BUDGET`] does
    /// not prune it (agent08 fix #3 / W2-17): a snapshot taken mid-commit can miss a
    /// tab that is still loading, and eight re-admissions are still to come in that
    /// window. The entry stays unlisted in that reply either way; only the cache —
    /// and the detach hooks — wait out the grace. Adopted entries prune as before.
    created_at: HashMap<PageId, std::time::Instant>,
    connection_epoch: u64,
    next_page_id: u32,
}

impl PageState {
    /// Whether `page`'s entry predates listing `listing`, whose reply may then prune or rewrite
    /// it. An entry with no listing number (one `update_from_tab` wrote) predates every listing.
    fn predates(&self, page: &PageId, listing: u64) -> bool {
        self.fresh_as_of
            .get(page)
            .is_none_or(|&as_of| as_of < listing)
    }
}

pub struct PageManager {
    cdp: Arc<dyn CdpConnection>,
    hooks: PageManagerHooks,
    file_transfers: Option<Arc<crate::file_transfers::TransferState>>,
    accessibility: crate::AccessibilityDomain,
    /// Numbers each listing before its `Browser.getTabs` goes out. A listing's reply is applied
    /// only once the listing gets `state`, after any number of other replies were: one answered
    /// before a concurrent `Browser.createTab` but applied after that creation registered its
    /// tab used to prune the new page as closed, so the creation failed `PageTargetChanged`
    /// (a run's first `context.newPage` reported target closed). The numbers let a listing tell
    /// which entries are newer than its reply ([`PageState::fresh_as_of`]).
    listings: AtomicU64,
    /// Serializes target creation across every view sharing this manager: one browser
    /// serves every agent, so parallel opens must not interleave their
    /// create -> register -> readback sequences. Held only for creation (bounded by
    /// the readback poll), never across navigation, so single-agent opens are
    /// unchanged and parallel opens queue for creation only, then load in parallel.
    /// Listings do not take it: they stay free-running and are kept safe by the
    /// `fresh_as_of` numbering plus the target+tab identity check in
    /// `register_created`/`publish_created_readback`. Lock order is
    /// creation -> state, and no creation path calls `list`, so it cannot re-enter.
    creation_lock: Mutex<()>,
    /// Outer concurrency cap for creation (Issue 7; see `open_gate`): bounds how
    /// many opens may be in flight across every view sharing this manager and
    /// gives excess opens a bounded, typed wait instead of an unbounded queue
    /// on `creation_lock`. Always acquired *before* `creation_lock` (permit ->
    /// creation -> state); never acquired while either inner lock is held, and
    /// never twice for one logical open — see `open_gate`'s module docs.
    open_gate: Arc<OpenGate>,
    /// Never held across a send on `cdp`, because a send refused as gone takes this lock to
    /// forget its session (see `BrowserSession::forget_session`).
    state: Mutex<PageState>,
}

impl PageManager {
    #[must_use]
    pub fn new(cdp: Arc<dyn CdpConnection>, hooks: PageManagerHooks) -> Self {
        Self {
            state: Mutex::new(PageState {
                connection_epoch: cdp.connection_epoch(),
                next_page_id: 1,
                ..PageState::default()
            }),
            cdp,
            hooks,
            file_transfers: None,
            accessibility: crate::AccessibilityDomain::Off,
            listings: AtomicU64::new(0),
            creation_lock: Mutex::new(()),
            open_gate: OpenGate::from_env(),
        }
    }

    /// The creation serialization gate (see `creation_lock`). Bound creation in
    /// `BrowserView::open_page` holds it across its `Browser.createTab` and
    /// `adopt_created` only; `new_page_info` holds it for its whole sequence.
    pub(crate) async fn lock_creation(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.creation_lock.lock().await
    }

    /// The outer Issue 7 cap (see `open_gate`). Exposed for diagnostics
    /// (`snapshot()`); acquisition goes through `acquire_open_slot`.
    pub(crate) fn open_gate(&self) -> &Arc<OpenGate> {
        &self.open_gate
    }

    /// Acquire an open-gate permit for one logical creation, before any inner
    /// lock (see `open_gate` for the lock-order contract). A queue timeout
    /// creates no target, so it cannot orphan a handle: it surfaces as a
    /// `queue_timeout: ...; retry the call` message the caller may retry.
    pub(crate) async fn acquire_open_slot(
        &self,
        session_key: &str,
    ) -> Result<GatePermit, CoreError> {
        self.open_gate
            .acquire(session_key, None)
            .await
            .map_err(|err| CoreError::Message(err.to_string()))
    }

    pub(crate) fn with_file_transfers(
        mut self,
        transfers: Arc<crate::file_transfers::TransferState>,
    ) -> Self {
        self.file_transfers = Some(transfers);
        self
    }

    pub(crate) fn with_accessibility(mut self, accessibility: crate::AccessibilityDomain) -> Self {
        self.accessibility = accessibility;
        self
    }

    pub async fn list(&self) -> Result<Vec<PageInfo>, CoreError> {
        self.list_with_epoch(None).await
    }

    /// View-owned reconciliation still sees the full browser, but cannot publish work to a
    /// replacement connection. Global callers retain the original unrestricted entry point.
    pub(crate) async fn list_with_epoch(
        &self,
        guard: Option<crate::connection::EpochGuard>,
    ) -> Result<Vec<PageInfo>, CoreError> {
        self.ensure_connected_with_epoch(guard.as_ref()).await?;
        let listing = self.listings.fetch_add(1, Ordering::SeqCst) + 1;
        let root = ProtocolSession::root(self.cdp.clone()).with_epoch_guard(guard.clone());
        let result: NativeTabs = root.send("Browser.getTabs", json!({})).await?;
        let tabs = result
            .tabs
            .into_iter()
            .filter(|tab| {
                !EXCLUDED_URL_PREFIXES
                    .iter()
                    .any(|prefix| tab.url.starts_with(prefix))
            })
            .collect::<Vec<_>>();

        let mut detached = Vec::new();
        let mut state = self.state.lock().await;
        if let Some(guard) = &guard {
            guard.check(self.cdp.as_ref())?;
        }
        let mut seen = Vec::<TargetId>::new();
        let mut listed = Vec::<PageId>::new();
        for tab in tabs {
            let target_id = TargetId(tab.target_id.clone());
            seen.push(target_id.clone());
            let existing_page_id = find_by_target(&state.pages, &target_id)
                .or_else(|| find_by_tab(&state.pages, TabId(tab.tab_id)));
            if let Some(page_id) = existing_page_id {
                listed.push(page_id.clone());
                if !state.predates(&page_id, listing) {
                    continue;
                }
                state.fresh_as_of.insert(page_id.clone(), listing);
                let mut stale_target = None;
                if let Some(existing) = state.pages.get_mut(&page_id) {
                    if existing.target_id != target_id {
                        stale_target = Some(existing.target_id.clone());
                    }
                    let prior_window = existing.window_id;
                    *existing = page_info_from_tab(page_id.clone(), tab, prior_window);
                }
                if let Some(stale_target) = stale_target {
                    state.sessions.remove(&stale_target);
                }
            } else {
                let page_id = PageId(state.next_page_id);
                state.next_page_id += 1;
                listed.push(page_id.clone());
                state.fresh_as_of.insert(page_id.clone(), listing);
                state
                    .pages
                    .insert(page_id.clone(), page_info_from_tab(page_id, tab, None));
            }
        }

        let existing = state.pages.keys().cloned().collect::<Vec<_>>();
        for page_id in existing {
            let Some(info) = state.pages.get(&page_id) else {
                continue;
            };
            if !seen.contains(&info.target_id) && state.predates(&page_id, listing) {
                // Prune grace: a young agent-created tab a listing missed is
                // mid-commit more often than closed; keep its entry (unlisted
                // in this reply) so its load wait's re-admissions still resolve.
                let in_grace = state.agent_created.contains(&page_id)
                    && state
                        .created_at
                        .get(&page_id)
                        .is_some_and(|at| at.elapsed() < timeouts::ARRIVAL_READY_BUDGET);
                if in_grace {
                    continue;
                }
                let info = state.pages.remove(&page_id);
                if let Some(info) = info {
                    state.sessions.remove(&info.target_id);
                    state.agent_created.remove(&page_id);
                    state.fresh_as_of.remove(&page_id);
                    state.created_at.remove(&page_id);
                    let after = self.hooks.on_page_removed.as_ref().map(|hook| hook(&info));
                    detached.push((page_id, info.tab_id, info.target_id, after));
                }
            }
        }

        // What this reply listed, not the whole cache: an entry newer than the reply stays
        // cached, but a tab the reply did not show is not reported open by it, so a caller
        // comparing listings (the SDK's tab watch) still learns of a close.
        listed.sort_by_key(|page| page.0);
        listed.dedup();
        let pages = listed
            .iter()
            .filter_map(|page_id| state.pages.get(page_id).cloned())
            .collect::<Vec<_>>();
        drop(state);
        for (page_id, tab, target, after) in detached {
            if let Some(after) = after {
                after();
            }
            if let Some(callback) = &self.hooks.on_page_detached {
                callback(page_id, tab, target);
            }
        }
        Ok(pages)
    }

    /// Snapshot only: callers must first reconcile the complete native inventory. A view must
    /// never prune global page ownership using only its projected response.
    pub async fn known_page_ids(&self) -> BTreeSet<PageId> {
        self.state.lock().await.pages.keys().cloned().collect()
    }

    /// Admission brackets attachment because PageId survives replacement of a tab's TargetId.
    /// Retry one replacement, then fail rather than attach an unadmitted incarnation.
    pub async fn get_session_admitted(
        &self,
        page_id: PageId,
        admission: &dyn PageAdmission,
    ) -> Result<PageSession, CoreError> {
        self.get_session_admitted_with_epoch(page_id, admission, None)
            .await
    }

    pub(crate) async fn get_session_admitted_with_epoch(
        &self,
        page_id: PageId,
        admission: &dyn PageAdmission,
        guard: Option<crate::connection::EpochGuard>,
    ) -> Result<PageSession, CoreError> {
        for _ in 0..2 {
            let before = self
                .refresh_with_epoch(page_id.clone(), guard.clone())
                .await?
                .ok_or_else(|| CoreError::UnknownPage(page_id.clone()))?;
            admission.admit(&before)?;
            let session_id = self
                .attach_with_epoch(before.target_id.clone(), page_id.clone(), guard.clone())
                .await?;
            let after = self
                .refresh_with_epoch(page_id.clone(), guard.clone())
                .await?
                .ok_or_else(|| CoreError::UnknownPage(page_id.clone()))?;
            if before.target_id != after.target_id {
                continue;
            }
            admission.admit(&after)?;
            return Ok(PageSession {
                target_id: after.target_id,
                session_id: session_id.clone(),
                session: ProtocolSession::for_session(self.cdp.clone(), session_id)
                    .with_epoch_guard(guard),
                url: after.url,
            });
        }
        Err(TargetError::PageTargetChanged(page_id).into())
    }

    pub(crate) async fn page_for_session(&self, session: &SessionId) -> Option<PageInfo> {
        let state = self.state.lock().await;
        let target = state
            .sessions
            .iter()
            .find_map(|(target, id)| (id == session).then_some(target))?;
        state
            .pages
            .values()
            .find(|page| &page.target_id == target)
            .cloned()
    }

    /// Synchronous signal reads use only the last reconciled inventory, never initiate CDP.
    /// A busy registry fails closed; browser operations still perform fresh async admission.
    pub(crate) fn admitted_cached(
        &self,
        page: &PageId,
        scope: &crate::CapturedScope,
        windows: &BTreeSet<WindowId>,
    ) -> bool {
        self.state
            .try_lock()
            .ok()
            .and_then(|state| state.pages.get(page).cloned())
            .is_some_and(|page| {
                page.browser_profile_id.as_ref() == Some(&scope.profile.browser_profile_id)
                    && scope.context_id.is_some()
                    && page.live_browser_context_id == scope.context_id
                    && page.window_id.is_some_and(|id| windows.contains(&id))
            })
    }

    pub async fn get_info(&self, page_id: PageId) -> Option<PageInfo> {
        self.state.lock().await.pages.get(&page_id).cloned()
    }

    /// Looks up a native tab in the current cache without refreshing it or contacting CDP.
    /// SDK callers retain the returned core id only for the admitted operation.
    pub async fn get_info_by_tab(&self, tab: TabId) -> Option<PageInfo> {
        self.state
            .lock()
            .await
            .pages
            .values()
            .find(|info| info.tab_id == tab)
            .cloned()
    }

    /// Re-register an incarnation that reconciliation pruned (or re-listed under a
    /// fresh page id) while its load was still in flight, under the page id its
    /// creator was handed. Same tab + same target is the same incarnation, so
    /// this is recovery, not adoption: a different target under the same page id
    /// is still refused, and a duplicate entry the re-listing allocated for the
    /// same tab collapses silently (no detach hook: the tab never closed).
    /// Removal still belongs to [`Self::close`] and to a listing that no longer
    /// sees the tab at all.
    pub(crate) async fn restore_incarnation(&self, info: PageInfo) -> Result<PageInfo, CoreError> {
        let mut state = self.state.lock().await;
        if let Some(current) = state.pages.get(&info.page_id) {
            if current.target_id == info.target_id && current.tab_id == info.tab_id {
                return Ok(current.clone());
            }
            return Err(TargetError::PageTargetChanged(info.page_id.clone()).into());
        }
        let duplicates = state
            .pages
            .values()
            .filter(|page| page.tab_id == info.tab_id || page.target_id == info.target_id)
            .map(|page| page.page_id.clone())
            .collect::<Vec<_>>();
        let mut was_agent_created = false;
        let mut created_at = None;
        for page_id in duplicates {
            if let Some(old) = state.pages.remove(&page_id) {
                state.sessions.remove(&old.target_id);
                state.fresh_as_of.remove(&page_id);
                if let Some(at) = state.created_at.remove(&page_id) {
                    created_at = Some(at);
                }
                if state.agent_created.remove(&page_id) {
                    was_agent_created = true;
                }
            }
        }
        state.pages.insert(info.page_id.clone(), info.clone());
        if was_agent_created {
            state.agent_created.insert(info.page_id.clone());
            state.created_at.insert(
                info.page_id.clone(),
                created_at.unwrap_or_else(std::time::Instant::now),
            );
        }
        state
            .fresh_as_of
            .insert(info.page_id.clone(), self.listings.load(Ordering::SeqCst));
        Ok(info)
    }

    pub async fn get_tab_id(&self, page_id: PageId) -> Option<TabId> {
        self.state
            .lock()
            .await
            .pages
            .get(&page_id)
            .map(|info| info.tab_id)
    }

    /// Whether core opened `page` for the agent, registering it from its own create reply, as
    /// opposed to adopting it from the browser's tab list. Only such tabs get focus emulation
    /// (#2778) and file-chooser interception when core attaches to them. An adopted, closed or
    /// unknown page is `false`.
    pub async fn is_agent_created(&self, page: &PageId) -> bool {
        self.state.lock().await.agent_created.contains(page)
    }

    pub async fn get_session(&self, page_id: PageId) -> Result<PageSession, CoreError> {
        let reconnected = self.ensure_connected().await?;
        let mut info = self.state.lock().await.pages.get(&page_id).cloned();
        if info.is_none() || reconnected {
            self.list().await?;
            info = self.state.lock().await.pages.get(&page_id).cloned();
        }
        let info = info.ok_or_else(|| CoreError::UnknownPage(page_id.clone()))?;
        let session_id = self.attach(info.target_id.clone(), page_id).await?;
        Ok(PageSession {
            target_id: info.target_id,
            session_id: session_id.clone(),
            session: ProtocolSession::for_session(self.cdp.clone(), session_id),
            url: info.url,
        })
    }

    pub async fn get_attached_session(&self, page_id: PageId) -> Option<ProtocolSession> {
        let state = self.state.lock().await;
        let info = state.pages.get(&page_id)?;
        let session_id = state.sessions.get(&info.target_id)?;
        Some(ProtocolSession::for_session(
            self.cdp.clone(),
            session_id.clone(),
        ))
    }

    pub async fn get_active(&self) -> Result<Option<PageInfo>, CoreError> {
        self.ensure_connected().await?;
        let root = ProtocolSession::root(self.cdp.clone());
        let result: browser::GetActiveTabResult =
            root.send("Browser.getActiveTab", json!({})).await?;
        let Some(tab) = result.tab else {
            return Ok(None);
        };
        self.list().await?;
        let state = self.state.lock().await;
        Ok(find_by_target(&state.pages, &TargetId(tab.target_id))
            .and_then(|page_id| state.pages.get(&page_id).cloned()))
    }

    pub async fn get_active_session_for_window(
        &self,
        window_id: WindowId,
    ) -> Result<PageSession, CoreError> {
        self.ensure_connected().await?;
        let root = ProtocolSession::root(self.cdp.clone());
        let result: browser::GetActiveTabResult = root
            .send("Browser.getActiveTab", json!({ "windowId": window_id.0 }))
            .await?;
        let Some(tab) = result.tab else {
            return Err(CoreError::Message(format!(
                "No active tab in window {window_id}"
            )));
        };
        let page_id = self
            .ensure_page_id_for_target(TargetId(tab.target_id.clone()))
            .await?;
        let session_id = self
            .attach(TargetId(tab.target_id.clone()), page_id)
            .await?;
        Ok(PageSession {
            target_id: TargetId(tab.target_id),
            session_id: session_id.clone(),
            session: ProtocolSession::for_session(self.cdp.clone(), session_id),
            url: tab.url,
        })
    }

    pub async fn refresh(&self, page_id: PageId) -> Result<Option<PageInfo>, CoreError> {
        self.refresh_with_epoch(page_id, None).await
    }

    pub(crate) async fn refresh_with_epoch(
        &self,
        page_id: PageId,
        guard: Option<crate::connection::EpochGuard>,
    ) -> Result<Option<PageInfo>, CoreError> {
        self.ensure_connected_with_epoch(guard.as_ref()).await?;
        let info = {
            let state = self.state.lock().await;
            state.pages.get(&page_id).cloned()
        };
        let Some(info) = info else {
            self.list_with_epoch(guard).await?;
            return Ok(self.state.lock().await.pages.get(&page_id).cloned());
        };
        let root = ProtocolSession::root(self.cdp.clone()).with_epoch_guard(guard.clone());
        let refreshed = root
            .send::<_, NativeTabReply>("Browser.getTabInfo", json!({ "tabId": info.tab_id.0 }))
            .await;
        match refreshed {
            Ok(result) => {
                let updated = page_info_from_tab(page_id.clone(), result.tab, info.window_id);
                let mut state = self.state.lock().await;
                if let Some(guard) = &guard {
                    guard.check(self.cdp.as_ref())?;
                }
                let Some(current) = state.pages.get(&page_id) else {
                    return Ok(None);
                };
                // A newer list or refresh may have rebound this reusable page id during CDP work.
                if current != &info {
                    return Ok(Some(current.clone()));
                }
                if updated.target_id != info.target_id {
                    state.sessions.remove(&info.target_id);
                }
                // A refresh reply applied now is newer than any listing started
                // before this point, exactly as for a creation registration:
                // stamp it so such a listing cannot rewrite or prune it with its
                // older reply (see `fresh_as_of`).
                state
                    .fresh_as_of
                    .insert(page_id.clone(), self.listings.load(Ordering::SeqCst));
                state.pages.insert(page_id, updated.clone());
                Ok(Some(updated))
            }
            Err(err @ CoreError::Target(_)) => Err(err),
            Err(_err) => {
                self.list_with_epoch(guard).await?;
                Ok(self.state.lock().await.pages.get(&page_id).cloned())
            }
        }
    }

    pub async fn resolve_tab_ids(
        &self,
        tab_ids: &[TabId],
    ) -> Result<HashMap<TabId, PageId>, CoreError> {
        self.list().await?;
        let state = self.state.lock().await;
        let mut out = HashMap::new();
        for info in state.pages.values() {
            if tab_ids.contains(&info.tab_id) {
                out.insert(info.tab_id, info.page_id.clone());
            }
        }
        Ok(out)
    }

    /// Opens a tab on about:blank. [`crate::BrowserView::open_page`] then navigates it.
    pub async fn new_blank_page(&self, opts: NewPageOptions) -> Result<PageId, CoreError> {
        let (creation, _) = self.new_page_info(opts).await?;
        Ok(creation.original.page_id)
    }

    /// Ordinary unbound creation keeps its placement and best-effort default grouping. Once
    /// native creation returns, all follow-up work belongs to that exact target and epoch;
    /// neither a later registry lookup nor the navigation that follows may provide a new
    /// initial identity. The tab opens on about:blank, which is ready at once.
    pub(crate) async fn new_page_info(
        &self,
        opts: NewPageOptions,
    ) -> Result<(PageCreation, PageInfo), CoreError> {
        // Outer cap first (Issue 7, see `open_gate`): bounded, typed wait for an
        // open slot before anything is created. This is the ONLY permit for this
        // logical open — callers (the unbound branch of `open_page`) must not
        // pre-acquire. Unbound creation has no transport-session identity in
        // core, so it shares the "default" bucket (global cap/timeout apply;
        // fairness is FIFO within it).
        let _open_permit = self.acquire_open_slot("default").await?;
        // One creation at a time on the shared browser (see `creation_lock`): the
        // native create, registration and readback below are one critical section.
        // No step here lists tabs, so holding the gate cannot re-enter it.
        let _creation = self.lock_creation().await;
        self.ensure_connected().await?;
        let epoch = self.cdp.connection_epoch();
        let root = ProtocolSession::root(self.cdp.clone());
        let mut params = serde_json::Map::new();
        params.insert("url".to_string(), Value::String(BLANK_URL.to_string()));
        if let Some(ref context) = opts.browser_context_id {
            params.insert(
                "browserContextId".to_string(),
                Value::String(context.0.clone()),
            );
        }
        if let Some(background) = opts.background {
            params.insert("background".to_string(), Value::Bool(background));
        }
        if let Some(window_id) = opts.window_id {
            params.insert("windowId".to_string(), Value::from(window_id.0));
        }
        let created: NativeTabReply = root
            .send("Browser.createTab", Value::Object(params))
            .await?;
        let creation = self
            .register_created(created.tab, BLANK_URL, epoch, None)
            .await?;
        // The tab exists in the browser from here on. Anything below that fails
        // before the caller receives the page must close it again: the handle
        // was never handed out, and an about:blank tab nobody owns is only
        // reaped by the host's idle sweep, if it is ever attributed to the
        // agent at all (agent34, Issue 12).
        let result = self.finish_new_page(&creation, opts, root.clone()).await;
        if result.is_err() {
            self.close_created(&creation).await;
        }
        result
    }

    async fn finish_new_page(
        &self,
        creation: &PageCreation,
        opts: NewPageOptions,
        root: ProtocolSession,
    ) -> Result<(PageCreation, PageInfo), CoreError> {
        let creation = creation.clone();
        let root = root.with_epoch_guard(Some(creation.guard.clone()));
        let tab_id = creation.original.tab_id.0;

        // Retry only until the new tab answers at all. Readiness used to be
        // decided here too, by polling load_progress to 1.0 for up to 3000ms,
        // which is the load event rather than the page being usable: measured
        // on this surface, three of seven page opens returned on that
        // exhaustion having learned nothing, and the work that followed each
        // took under 25ms. Stability answers it below instead.
        let mut tab = None;
        for _attempt in 0..timeouts::NEW_PAGE_ANSWERS_ATTEMPTS {
            let result = root
                .send::<_, NativeTabReply>("Browser.getTabInfo", json!({ "tabId": tab_id }))
                .await;
            match result {
                Ok(result) => {
                    tab = Some(self.created_readback(&creation, result.tab).await?);
                    break;
                }
                Err(err @ CoreError::Target(_)) => return Err(err),
                Err(_) => {}
            }
            sleep(timeouts::NEW_PAGE_READY_POLL).await;
        }
        let mut tab = tab
            .ok_or_else(|| CoreError::Message(format!("Tab {tab_id} not found after creation")))?;

        if let Some(group_id) = opts.tab_group_id {
            // The readiness loop can await registry locks and sleeps. Refresh the ORIGINAL
            // incarnation before the final native-tab mutation, never resolve its ID anew.
            let before: NativeTabReply = root
                .send("Browser.getTabInfo", json!({"tabId":tab_id}))
                .await?;
            tab = self.created_readback(&creation, before.tab).await?;
            let result: Result<browser::AddTabsToGroupResult, CoreError> = root
                .send(
                    "Browser.addTabsToGroup",
                    json!({ "groupId": group_id, "tabIds": [tab_id] }),
                )
                .await;
            match result {
                Err(err @ CoreError::Target(_)) => return Err(err),
                Err(err) => warn!("failed to add new page to default tab group: {err}"),
                Ok(_) => match root
                    .send::<_, NativeTabReply>("Browser.getTabInfo", json!({ "tabId": tab_id }))
                    .await
                {
                    Ok(result) => tab = self.created_readback(&creation, result.tab).await?,
                    Err(err @ CoreError::Target(_)) => return Err(err),
                    Err(_) => {}
                },
            }
        }
        self.publish_created_readback(&creation, &tab).await?;
        Ok((creation, tab))
    }

    /// Best-effort close of a tab this manager created whose open then failed
    /// before the page was handed to any caller (agent34, Issue 12). The tab
    /// is closed only while the registry still maps its page to the exact
    /// incarnation creation returned: if a concurrent listing rebound the
    /// page to a replacement target, that replacement is someone else's tab
    /// and is left alone. A tab the browser already dropped needs no close.
    /// Errors are swallowed: the original creation failure is the result the
    /// caller sees, and the host's orphan sweep is the backstop for a close
    /// that could not be sent (a lost connection closes nothing).
    pub(crate) async fn close_created(&self, creation: &PageCreation) {
        let original = &creation.original;
        let still_ours = {
            let state = self.state.lock().await;
            state
                .pages
                .get(&original.page_id)
                .is_none_or(|current| original.same_incarnation(current))
        };
        if still_ours {
            let root = ProtocolSession::root(self.cdp.clone());
            let _: Result<Value, CoreError> = root
                .send("Browser.closeTab", json!({ "tabId": original.tab_id.0 }))
                .await;
        }
        let mut detached = None;
        {
            let mut state = self.state.lock().await;
            if state
                .pages
                .get(&original.page_id)
                .is_some_and(|current| original.same_incarnation(current))
            {
                let removed = state.pages.remove(&original.page_id);
                state.sessions.remove(&original.target_id);
                state.agent_created.remove(&original.page_id);
                state.fresh_as_of.remove(&original.page_id);
                let after = removed
                    .as_ref()
                    .and_then(|info| self.hooks.on_page_removed.as_ref().map(|hook| hook(info)));
                detached = removed.map(|info| (info.tab_id, info.target_id, after));
            }
        }
        if let Some((tab_id, target_id, after)) = detached {
            if let Some(after) = after {
                after();
            }
            if let Some(callback) = &self.hooks.on_page_detached {
                callback(original.page_id.clone(), tab_id, target_id);
            }
        }
    }

    /// Return the actual native create snapshot, rather than only its reusable registry ID.
    /// A bound view must seed admission from this return before its first readiness await.
    pub(crate) async fn adopt_created(
        &self,
        raw: Value,
        url: &str,
        guard: EpochGuard,
    ) -> Result<PageCreation, CoreError> {
        let tab: NativeTab =
            serde_json::from_value(raw).map_err(|err| CoreError::Message(err.to_string()))?;
        self.register_created(tab, url, guard.expected, Some(guard.invalidated))
            .await
    }

    async fn register_created(
        &self,
        mut tab: NativeTab,
        url: &str,
        epoch: u64,
        invalidated: Option<TargetError>,
    ) -> Result<PageCreation, CoreError> {
        if tab.url.is_empty() {
            tab.url = url.to_string();
        }
        let mut state = self.state.lock().await;
        let existing = find_by_target(&state.pages, &TargetId(tab.target_id.clone()))
            .or_else(|| find_by_tab(&state.pages, TabId(tab.tab_id)));
        let page_id = existing.unwrap_or_else(|| {
            let id = PageId(state.next_page_id);
            state.next_page_id += 1;
            id
        });
        let guard = EpochGuard {
            expected: epoch,
            invalidated: invalidated
                .unwrap_or_else(|| TargetError::PageTargetChanged(page_id.clone())),
        };
        guard.check(self.cdp.as_ref())?;
        let original = page_info_from_tab(page_id.clone(), tab, None);
        // A concurrent global reconciliation may have seen creation already, or may have
        // rebound its native tab. Preserve the allocated ID, but never overwrite replacement
        // identity with an older response and then treat a fresh read as original creation.
        // Ownership here is the native tab identity (`same_tab_incarnation`): a listing
        // that registered this same tab may report its placement with different
        // completeness than the create reply, and that alone is not a replacement.
        // Placement admission is rechecked by the owning view against its scope.
        if let Some(current) = state.pages.get(&page_id)
            && !original.same_tab_incarnation(current)
        {
            return Err(TargetError::PageTargetChanged(page_id).into());
        }
        state.pages.insert(page_id.clone(), original.clone());
        state.agent_created.insert(page_id.clone());
        state
            .created_at
            .insert(page_id.clone(), std::time::Instant::now());
        // Any listing started before now may have been answered before this tab existed.
        state
            .fresh_as_of
            .insert(page_id.clone(), self.listings.load(Ordering::SeqCst));
        Ok(PageCreation { original, guard })
    }

    async fn created_readback(
        &self,
        creation: &PageCreation,
        tab: NativeTab,
    ) -> Result<PageInfo, CoreError> {
        let mut fresh = page_info_from_tab(
            creation.original.page_id.clone(),
            tab,
            creation.original.window_id,
        );
        if fresh.url.is_empty() {
            fresh.url.clone_from(&creation.original.url);
        }
        self.publish_created_readback(creation, &fresh).await?;
        Ok(fresh)
    }

    /// Readbacks can update loading/title/group data only while both the native response and
    /// the registry still describe creation. This check also closes the registration lock
    /// handoff: another global list cannot make a replacement authoritative for this call.
    /// "Still describe creation" is the native tab identity (`same_tab_incarnation`):
    /// a concurrent listing triggered by another agent's open may rewrite this entry
    /// from a reply that reports placement (window/profile/context) less completely
    /// than the create reply, and a readback reply may do the same. That is not a
    /// target change; expecting the full placement here made parallel opens fail
    /// `PageTargetChanged` mid-creation. A different target or tab still fails, and
    /// placement admission remains the owning view's scope check on later calls.
    async fn publish_created_readback(
        &self,
        creation: &PageCreation,
        fresh: &PageInfo,
    ) -> Result<(), CoreError> {
        let mut state = self.state.lock().await;
        creation.guard.check(self.cdp.as_ref())?;
        if !creation.original.same_tab_incarnation(fresh)
            || state
                .pages
                .get(&creation.original.page_id)
                .is_none_or(|current| !creation.original.same_tab_incarnation(current))
        {
            return Err(TargetError::PageTargetChanged(creation.original.page_id.clone()).into());
        }
        state
            .fresh_as_of
            .insert(fresh.page_id.clone(), self.listings.load(Ordering::SeqCst));
        state.pages.insert(fresh.page_id.clone(), fresh.clone());
        Ok(())
    }

    pub async fn close(&self, page_id: PageId) -> Result<(), CoreError> {
        let info = self
            .state
            .lock()
            .await
            .pages
            .get(&page_id)
            .cloned()
            .ok_or_else(|| CoreError::UnknownPageShort(page_id.clone()))?;
        let root = ProtocolSession::root(self.cdp.clone());
        let _: Value = root
            .send("Browser.closeTab", json!({ "tabId": info.tab_id.0 }))
            .await?;
        let mut state = self.state.lock().await;
        // The awaited transport can overlap a cache rebind. Only the entry actually
        // removed here owns the session and detach notification. A concurrent prune may
        // already have removed it and delivered its cleanup.
        let Some(removed) = state.pages.remove(&page_id) else {
            return Ok(());
        };
        state.sessions.remove(&removed.target_id);
        state.agent_created.remove(&page_id);
        state.fresh_as_of.remove(&page_id);
        state.created_at.remove(&page_id);
        let after = self
            .hooks
            .on_page_removed
            .as_ref()
            .map(|hook| hook(&removed));
        drop(state);
        if let Some(after) = after {
            after();
        }
        if let Some(callback) = &self.hooks.on_page_detached {
            callback(page_id, removed.tab_id, removed.target_id);
        }
        Ok(())
    }

    pub async fn move_page(
        &self,
        page_id: PageId,
        opts: MovePageOptions,
    ) -> Result<PageInfo, CoreError> {
        self.ensure_connected().await?;
        let info = self
            .refresh(page_id.clone())
            .await?
            .ok_or_else(|| CoreError::UnknownPage(page_id.clone()))?;
        let root = ProtocolSession::root(self.cdp.clone());
        let result: NativeTabReply = root
            .send(
                "Browser.moveTab",
                json!({
                    "tabId": info.tab_id.0,
                    "windowId": opts.window_id.map(|id| id.0),
                    "index": opts.index
                }),
            )
            .await?;
        self.update_from_tab(page_id, result.tab).await
    }

    pub async fn detach_session(&self, session_id: &SessionId) {
        let mut state = self.state.lock().await;
        let target = state
            .sessions
            .iter()
            .find_map(|(target_id, existing)| (existing == session_id).then(|| target_id.clone()));
        if let Some(target) = target {
            state.sessions.remove(&target);
        }
    }

    async fn attach(&self, target_id: TargetId, page_id: PageId) -> Result<SessionId, CoreError> {
        self.attach_with_epoch(target_id, page_id, None).await
    }

    async fn attach_with_epoch(
        &self,
        target_id: TargetId,
        page_id: PageId,
        guard: Option<crate::connection::EpochGuard>,
    ) -> Result<SessionId, CoreError> {
        self.ensure_connected_with_epoch(guard.as_ref()).await?;
        let (cached, owned) = {
            let state = self.state.lock().await;
            (
                state.sessions.get(&target_id).cloned(),
                state.agent_created.contains(&page_id),
            )
        };
        if let Some(cached) = cached {
            // The background tab registry can attach between native creation and our create
            // receipt. Once the receipt claims this tab, upgrade that cached session too.
            if owned && let Some(transfers) = &self.file_transfers {
                let session = ProtocolSession::for_session(self.cdp.clone(), cached.clone())
                    .with_epoch_guard(guard.clone());
                transfers.intercept(&session).await?;
            }
            return Ok(cached);
        }

        let root = ProtocolSession::root(self.cdp.clone()).with_epoch_guard(guard.clone());
        let attached: target::AttachToTargetResult = root
            .send(
                "Target.attachToTarget",
                json!({ "targetId": target_id.as_str(), "flatten": true }),
            )
            .await?;
        let session_id = SessionId::from(attached.session_id);
        // Infrastructure setup and its frame-registration hook keep the epoch even though
        // they do not use the caller's page-method policy (e.g. Target.setAutoAttach).
        let session = ProtocolSession::for_session(self.cdp.clone(), session_id.clone())
            .with_epoch_guard(guard.clone());
        let _: Value = session.send("Page.enable", json!({})).await?;
        let _: Value = session.send("DOM.enable", json!({})).await?;
        // No `Runtime.enable`: with it on, every console call the page makes serializes its
        // arguments for the inspector, and sites time that to detect DevTools and blank or
        // close themselves. Runtime commands work without it; `PageSignals::harvest_console`
        // turns it on only for the instant it takes to collect the console history.
        // `Accessibility.enable` is opt-in; `crate::AccessibilityDomain` says what it costs.
        if self.accessibility == crate::AccessibilityDomain::Enabled {
            let _: Value = session.send("Accessibility.enable", json!({})).await?;
        }
        let _ = session
            .send::<_, Value>("Runtime.runIfWaitingForDebugger", json!({}))
            .await;
        // Agent tabs open in the background, where Chromium throttles layout,
        // hit-testing and the compositor, so click/fill wait seconds for a CDP
        // ack. Emulating focus keeps a tab the agent opened rendering at full
        // speed. Scoped to agent-created tabs so an adopted user tab keeps its
        // real focus state; best-effort, so it never fails attach (#2778).
        let is_agent_created = self.is_agent_created(&page_id).await;
        // Intercept before the page is exposed to any caller. Adopted user tabs retain their
        // native picker; explicit upload on one borrows interception for that operation only.
        if is_agent_created && let Some(transfers) = &self.file_transfers {
            transfers.intercept(&session).await?;
        }
        if is_agent_created
            && let Err(err) = session
                .send::<_, Value>(
                    "Emulation.setFocusEmulationEnabled",
                    json!({ "enabled": true }),
                )
                .await
        {
            warn!("failed to enable focus emulation for agent page {page_id:?}: {err}");
        }
        {
            let mut state = self.state.lock().await;
            if let Some(guard) = &guard {
                guard.check(self.cdp.as_ref())?;
            }
            state.sessions.insert(target_id, session_id.clone());
        }
        if let Some(callback) = &self.hooks.on_session_attached {
            callback(session, page_id, session_id.clone()).await?;
        }
        Ok(session_id)
    }

    async fn ensure_connected_with_epoch(
        &self,
        guard: Option<&crate::connection::EpochGuard>,
    ) -> Result<(), CoreError> {
        if let Some(guard) = guard {
            guard.check(self.cdp.as_ref())?;
            let mut state = self.state.lock().await;
            guard.check(self.cdp.as_ref())?;
            if state.connection_epoch != guard.expected {
                state.sessions.clear();
                state.connection_epoch = guard.expected;
            }
        } else {
            self.ensure_connected().await?;
        }
        Ok(())
    }

    async fn ensure_connected(&self) -> Result<bool, CoreError> {
        if !self.cdp.is_connected() {
            self.wait_for_connection().await?;
        }

        let epoch = self.cdp.connection_epoch();
        let mut state = self.state.lock().await;
        if epoch != state.connection_epoch {
            state.sessions.clear();
            state.connection_epoch = epoch;
            return Ok(true);
        }
        Ok(false)
    }

    async fn wait_for_connection(&self) -> Result<(), CoreError> {
        let deadline = tokio::time::Instant::now() + timeouts::WAIT_FOR_CONNECTION_TIMEOUT;
        while !self.cdp.is_connected() && tokio::time::Instant::now() < deadline {
            sleep(timeouts::WAIT_FOR_CONNECTION_POLL).await;
        }
        if self.cdp.is_connected() {
            Ok(())
        } else {
            Err(CoreError::Cdp(browseros_cdp::CdpError::NotConnected))
        }
    }

    async fn ensure_page_id_for_target(&self, target_id: TargetId) -> Result<PageId, CoreError> {
        if let Some(page_id) = find_by_target(&self.state.lock().await.pages, &target_id) {
            return Ok(page_id);
        }
        self.list().await?;
        find_by_target(&self.state.lock().await.pages, &target_id).ok_or_else(|| {
            CoreError::Message(format!("Could not resolve pageId for target {target_id}"))
        })
    }

    async fn update_from_tab(
        &self,
        page_id: PageId,
        tab: NativeTab,
    ) -> Result<PageInfo, CoreError> {
        let prior_window = self
            .state
            .lock()
            .await
            .pages
            .get(&page_id)
            .and_then(|info| info.window_id);
        let updated = page_info_from_tab(page_id.clone(), tab, prior_window);
        let mut state = self.state.lock().await;
        // As in `refresh_with_epoch`: this reply was applied now, so no listing
        // started earlier may rewrite or prune it with an older reply.
        state
            .fresh_as_of
            .insert(page_id.clone(), self.listings.load(Ordering::SeqCst));
        state.pages.insert(page_id, updated.clone());
        Ok(updated)
    }
}

/// Where every new tab starts. It is ready at once, so creation never waits on the page; the
/// requested URL is loaded afterwards by a navigation whose outcome the caller can see.
pub(crate) const BLANK_URL: &str = "about:blank";

#[derive(Debug, Clone, Default)]
pub struct NewPageOptions {
    pub browser_context_id: Option<BrowserContextId>,
    pub background: Option<bool>,
    pub window_id: Option<WindowId>,
    pub tab_group_id: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct MovePageOptions {
    pub window_id: Option<WindowId>,
    pub index: Option<i64>,
}

// Keep the full native reply: generated types on an older protocol snapshot discard the new
// identity fields. Parsing the same JSON into a sidecar works before and after protocol sync.
struct NativeTab {
    tab: browser::TabInfo,
    meta: ProfileMeta,
}
impl<'de> Deserialize<'de> for NativeTab {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Value::deserialize(deserializer)?;
        // Deserialize twice from the same raw reply. Two serde(flatten) fields would consume
        // identity keys in the generated type after protocol sync, leaving the sidecar empty.
        Ok(Self {
            tab: serde_json::from_value(raw.clone()).map_err(serde::de::Error::custom)?,
            meta: serde_json::from_value(raw).map_err(serde::de::Error::custom)?,
        })
    }
}
impl std::ops::Deref for NativeTab {
    type Target = browser::TabInfo;
    fn deref(&self) -> &Self::Target {
        &self.tab
    }
}
impl std::ops::DerefMut for NativeTab {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.tab
    }
}
#[derive(Deserialize)]
struct NativeTabs {
    tabs: Vec<NativeTab>,
}
#[derive(Deserialize)]
struct NativeTabReply {
    tab: NativeTab,
}

fn page_info_from_tab(page_id: PageId, tab: NativeTab, prior_window: Option<WindowId>) -> PageInfo {
    let NativeTab { tab, meta } = tab;
    PageInfo {
        page_id,
        target_id: TargetId(tab.target_id),
        tab_id: TabId(tab.tab_id),
        url: tab.url,
        title: tab.title,
        is_active: tab.is_active,
        is_loading: tab.is_loading,
        load_progress: tab.load_progress,
        is_pinned: tab.is_pinned,
        window_id: tab.window_id.map(WindowId).or_else(|| {
            // Older unbound binaries omit ownership. New metadata must never borrow stale
            // placement: a bound page needs an actual owning window from this native reply.
            if meta.browser_profile_id.is_none() && meta.live_browser_context_id.is_none() {
                prior_window
            } else {
                None
            }
        }),
        index: tab.index,
        group_id: tab.group_id,
        browser_profile_id: meta.browser_profile_id,
        live_browser_context_id: meta.live_browser_context_id,
    }
}

fn find_by_target(pages: &HashMap<PageId, PageInfo>, target_id: &TargetId) -> Option<PageId> {
    pages
        .values()
        .find(|info| &info.target_id == target_id)
        .map(|info| info.page_id.clone())
}

fn find_by_tab(pages: &HashMap<PageId, PageInfo>, tab_id: TabId) -> Option<PageId> {
    pages
        .values()
        .find(|info| info.tab_id == tab_id)
        .map(|info| info.page_id.clone())
}

#[cfg(test)]
mod tests {
    use super::{NewPageOptions, PageManager, PageManagerHooks};
    use crate::CdpConnection;
    use crate::testing::TestConnection;
    use serde_json::{Value, json};
    use std::error::Error;

    fn tab_json(tab_id: u64, target_id: &str) -> Value {
        json!({
            "tabId": tab_id,
            "targetId": target_id,
            "url": "https://example.com",
            "title": "Example",
            "isActive": true,
            "isLoading": false,
            "loadProgress": 1.0,
            "isPinned": false,
            "isHidden": false,
            "windowId": 3
        })
    }

    fn attach_responses() -> Vec<(&'static str, Value)> {
        vec![
            ("Target.attachToTarget", json!({ "sessionId": "session-7" })),
            ("Page.enable", json!({})),
            ("DOM.enable", json!({})),
            ("Accessibility.enable", json!({})),
            ("Runtime.runIfWaitingForDebugger", json!({})),
        ]
    }

    #[tokio::test]
    async fn list_omits_hidden_tab_enumeration_option() -> Result<(), Box<dyn Error>> {
        let connection = TestConnection::new([(
            "Browser.getTabs",
            json!({ "tabs": [tab_json(7, "target-7")] }),
        )]);
        let pages = PageManager::new(connection.clone(), PageManagerHooks::default())
            .list()
            .await?;

        assert_eq!(pages.len(), 1);
        assert_eq!(connection.calls()?[0].params, json!({}));
        Ok(())
    }

    #[tokio::test]
    async fn agent_created_tab_gets_focus_emulation_on_attach() -> Result<(), Box<dyn Error>> {
        let mut responses = vec![
            (
                "Browser.createTab",
                json!({ "tab": tab_json(7, "target-7") }),
            ),
            (
                "Browser.getTabInfo",
                json!({ "tab": tab_json(7, "target-7") }),
            ),
        ];
        responses.extend(attach_responses());
        responses.push(("Emulation.setFocusEmulationEnabled", json!({})));
        let connection = TestConnection::new(responses);
        let manager = PageManager::new(connection.clone(), PageManagerHooks::default());

        let page_id = manager.new_blank_page(NewPageOptions::default()).await?;
        manager.get_session(page_id).await?;

        let calls = connection.calls()?;
        let focus = calls
            .iter()
            .find(|call| call.method == "Emulation.setFocusEmulationEnabled");
        assert_eq!(
            focus.map(|call| &call.params),
            Some(&json!({ "enabled": true }))
        );
        assert!(
            !calls.iter().any(|call| call.method == "Runtime.enable"),
            "attaching must not leave console reporting on"
        );
        Ok(())
    }

    #[tokio::test]
    async fn adopted_tab_keeps_real_focus_state() -> Result<(), Box<dyn Error>> {
        let mut responses = vec![(
            "Browser.getTabs",
            json!({ "tabs": [tab_json(7, "target-7")] }),
        )];
        responses.extend(attach_responses());
        let connection = TestConnection::new(responses);
        let manager = PageManager::new(connection.clone(), PageManagerHooks::default());

        let pages = manager.list().await?;
        let page_id = pages.first().ok_or("adopted page missing")?.page_id.clone();
        manager.get_session(page_id).await?;

        let calls = connection.calls()?;
        assert!(
            !calls
                .iter()
                .any(|call| call.method == "Emulation.setFocusEmulationEnabled"),
            "adopted tab must not get focus emulation"
        );
        assert!(
            !calls.iter().any(|call| call.method == "Runtime.enable"),
            "attaching must not leave console reporting on"
        );
        Ok(())
    }

    #[tokio::test]
    async fn tab_lookup_tracks_target_replacement_without_listing() -> Result<(), Box<dyn Error>> {
        let connection = TestConnection::new([
            ("Browser.getTabs", json!({ "tabs": [tab_json(7, "first")] })),
            (
                "Browser.getTabs",
                json!({ "tabs": [tab_json(7, "replacement")] }),
            ),
        ]);
        let manager = PageManager::new(connection.clone(), PageManagerHooks::default());
        assert!(manager.get_info_by_tab(crate::TabId(7)).await.is_none());
        let original = manager.list().await?.remove(0);
        assert_eq!(
            manager.get_info_by_tab(crate::TabId(7)).await,
            Some(original.clone())
        );
        assert_eq!(
            connection.calls()?.len(),
            1,
            "the lookup must stay cache-only"
        );
        manager.list().await?;
        let replaced = manager
            .get_info_by_tab(crate::TabId(7))
            .await
            .ok_or("tab missing")?;
        assert_eq!(
            replaced.page_id, original.page_id,
            "the core id survives target replacement"
        );
        assert_eq!(replaced.target_id.0, "replacement");
        Ok(())
    }

    #[tokio::test]
    async fn detach_reports_tab_for_pruning_and_explicit_close() -> Result<(), Box<dyn Error>> {
        use std::sync::{Arc, Mutex};
        let removed = Arc::new(Mutex::new(Vec::new()));
        let hook_removed = Arc::clone(&removed);
        let hooks = PageManagerHooks {
            on_page_detached: Some(Arc::new(move |page, tab, target| {
                if let Ok(mut events) = hook_removed.lock() {
                    events.push((page, tab, target));
                }
            })),
            ..PageManagerHooks::default()
        };
        let mut excluded = tab_json(7, "first");
        excluded["url"] = json!("chrome-extension://excluded/page.html");
        let connection = TestConnection::new([
            ("Browser.getTabs", json!({ "tabs": [tab_json(7, "first")] })),
            ("Browser.getTabs", json!({ "tabs": [excluded] })),
            (
                "Browser.getTabs",
                json!({ "tabs": [tab_json(7, "returned")] }),
            ),
            ("Browser.closeTab", json!({})),
        ]);
        let manager = PageManager::new(connection, hooks);
        let first = manager.list().await?.remove(0);
        assert!(manager.list().await?.is_empty());
        assert!(manager.get_info_by_tab(crate::TabId(7)).await.is_none());
        let returned = manager.list().await?.remove(0);
        manager.close(returned.page_id.clone()).await?;
        assert!(manager.get_info_by_tab(crate::TabId(7)).await.is_none());
        assert_eq!(
            *removed.lock().map_err(|_| "hook mutex poisoned")?,
            vec![
                (first.page_id, crate::TabId(7), first.target_id),
                (returned.page_id, crate::TabId(7), returned.target_id),
            ]
        );
        Ok(())
    }

    /// Holds each call of the named methods until the test lets its scripted reply through, so
    /// a test can order that reply after other work: a close's after another listing, a
    /// listing's after a creation.
    struct HoldingConnection {
        inner: std::sync::Arc<TestConnection>,
        holds: Vec<Hold>,
    }

    /// One held method: `sent` fires as each call goes out, and each `resume` answers one.
    /// `sent_count` counts calls as they go out; a `Notify` permit coalesces repeats, so a
    /// test asserting that a second call has *not* gone out yet must poll the count.
    struct Hold {
        method: &'static str,
        sent: tokio::sync::Notify,
        resume: tokio::sync::Notify,
        sent_count: std::sync::atomic::AtomicUsize,
    }

    impl HoldingConnection {
        fn new(inner: std::sync::Arc<TestConnection>, methods: &[&'static str]) -> Self {
            let holds = methods
                .iter()
                .map(|&method| Hold {
                    method,
                    sent: tokio::sync::Notify::new(),
                    resume: tokio::sync::Notify::new(),
                    sent_count: std::sync::atomic::AtomicUsize::new(0),
                })
                .collect();
            Self { inner, holds }
        }

        fn hold(&self, method: &str) -> Result<&Hold, String> {
            self.holds
                .iter()
                .find(|hold| hold.method == method)
                .ok_or_else(|| format!("{method} is not held"))
        }

        async fn wait_if_held(&self, method: &str) {
            if let Ok(hold) = self.hold(method) {
                hold.sent_count
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                hold.sent.notify_one();
                hold.resume.notified().await;
            }
        }

        fn sent_count(&self, method: &str) -> Result<usize, String> {
            Ok(self
                .hold(method)?
                .sent_count
                .load(std::sync::atomic::Ordering::SeqCst))
        }
    }

    impl crate::CdpConnection for HoldingConnection {
        fn send<'a>(
            &'a self,
            method: &'a str,
            params: Value,
            session: Option<&'a crate::SessionId>,
        ) -> futures_util::future::BoxFuture<'a, Result<Value, browseros_cdp::CdpError>> {
            Box::pin(async move {
                self.wait_if_held(method).await;
                self.inner.send(method, params, session).await
            })
        }
        // A creation's readback is guarded by its epoch, so it goes out here.
        fn send_at_epoch<'a>(
            &'a self,
            expected: u64,
            method: &'a str,
            params: Value,
            session: Option<&'a crate::SessionId>,
        ) -> futures_util::future::BoxFuture<'a, Result<Value, browseros_cdp::CdpError>> {
            Box::pin(async move {
                self.wait_if_held(method).await;
                self.inner
                    .send_at_epoch(expected, method, params, session)
                    .await
            })
        }
        fn send_raw_json<'a>(
            &'a self,
            method: &'a str,
            params: &'a str,
            session: Option<&'a crate::SessionId>,
        ) -> futures_util::future::BoxFuture<'a, Result<String, browseros_cdp::CdpError>> {
            self.inner.send_raw_json(method, params, session)
        }
        fn events(
            &self,
        ) -> tokio::sync::broadcast::Receiver<std::sync::Arc<browseros_cdp::CdpEvent>> {
            self.inner.events()
        }
        fn events_targeted(
            &self,
            method: &str,
        ) -> tokio::sync::mpsc::UnboundedReceiver<browseros_cdp::CdpEvent> {
            self.inner.events_targeted(method)
        }
        fn is_connected(&self) -> bool {
            self.inner.is_connected()
        }
        fn connection_epoch(&self) -> u64 {
            self.inner.connection_epoch()
        }
    }

    #[tokio::test]
    async fn explicit_close_retires_the_binding_removed_after_its_transport()
    -> Result<(), Box<dyn Error>> {
        use crate::TargetId;
        use std::sync::{Arc, Mutex};
        for present in [true, false] {
            let second = if present {
                vec![tab_json(7, "T2")]
            } else {
                vec![]
            };
            let connection = Arc::new(HoldingConnection::new(
                TestConnection::new([
                    ("Browser.getTabs", json!({"tabs":[tab_json(7,"T1")]})),
                    ("Browser.getTabs", json!({"tabs":second})),
                    ("Browser.closeTab", json!({})),
                ]),
                &["Browser.closeTab"],
            ));
            let close = connection.hold("Browser.closeTab")?;
            let removed = Arc::new(Mutex::new(Vec::new()));
            let before = Arc::clone(&removed);
            let after = Arc::clone(&removed);
            let manager = PageManager::new(
                connection.clone(),
                PageManagerHooks {
                    on_page_removed: Some(Arc::new(move |info| {
                        before
                            .lock()
                            .unwrap_or_else(|error| panic!("hook mutex poisoned: {error}"))
                            .push(("removed", info.target_id.clone()));
                        Box::new(|| {})
                    })),
                    on_page_detached: Some(Arc::new(move |_, _, target| {
                        after
                            .lock()
                            .unwrap_or_else(|error| panic!("hook mutex poisoned: {error}"))
                            .push(("detached", target));
                    })),
                    ..PageManagerHooks::default()
                },
            );
            let first = manager.list().await?.remove(0);
            let replace = async {
                close.sent.notified().await;
                let current = manager.list().await?;
                if let Some(info) = current.first() {
                    assert_eq!(info.page_id, first.page_id);
                    manager
                        .state
                        .lock()
                        .await
                        .sessions
                        .insert(info.target_id.clone(), "current-session".into());
                }
                close.resume.notify_one();
                Ok::<_, crate::CoreError>(())
            };
            let (closed, changed) = tokio::join!(manager.close(first.page_id.clone()), replace);
            closed?;
            changed?;
            let target = TargetId(if present { "T2" } else { "T1" }.into());
            assert_eq!(
                *removed
                    .lock()
                    .unwrap_or_else(|error| panic!("hook mutex poisoned: {error}")),
                [("removed", target.clone()), ("detached", target.clone())]
            );
            assert!(manager.get_info_by_tab(crate::TabId(7)).await.is_none());
            assert!(!manager.state.lock().await.sessions.contains_key(&target));
            assert!(connection.is_connected());
        }
        Ok(())
    }

    /// The race behind a run's first `context.newPage` failing target closed when several tasks
    /// open tabs at once: the SDK's tab watch lists the tabs on every new page target, so one
    /// listing's reply, answered before another task's `Browser.createTab`, was applied after
    /// that creation registered its tab. It pruned the new page as closed, and the creation's
    /// readback found it gone (`PageTargetChanged`).
    #[tokio::test]
    async fn a_listing_answered_before_a_creation_keeps_the_page_it_registered()
    -> Result<(), Box<dyn Error>> {
        use std::sync::{Arc, Mutex};
        let connection = Arc::new(HoldingConnection::new(
            TestConnection::new([
                // The first listing's reply, from before the new tab existed.
                ("Browser.getTabs", json!({ "tabs": [] })),
                (
                    "Browser.createTab",
                    json!({ "tab": tab_json(7, "target-7") }),
                ),
                (
                    "Browser.getTabInfo",
                    json!({ "tab": tab_json(7, "target-7") }),
                ),
                // A listing sent after the creation, once the tab has closed.
                ("Browser.getTabs", json!({ "tabs": [] })),
            ]),
            &["Browser.getTabs", "Browser.getTabInfo"],
        ));
        let detached = Arc::new(Mutex::new(Vec::new()));
        let hook = Arc::clone(&detached);
        let manager = PageManager::new(
            connection.clone(),
            PageManagerHooks {
                on_page_detached: Some(Arc::new(move |page, _, _| {
                    hook.lock()
                        .unwrap_or_else(|error| panic!("hook mutex poisoned: {error}"))
                        .push(page);
                })),
                ..PageManagerHooks::default()
            },
        );
        let tabs = connection.hold("Browser.getTabs")?;
        let readback = connection.hold("Browser.getTabInfo")?;

        let listing = async {
            let listed = manager.list().await;
            readback.resume.notify_one();
            listed
        };
        let creation = async {
            tabs.sent.notified().await;
            manager.new_page_info(NewPageOptions::default()).await
        };
        // Once the creation has registered its tab and asked for the readback, the listing's
        // older reply arrives, and the readback is answered only after it was applied.
        let release = async {
            readback.sent.notified().await;
            tabs.resume.notify_one();
        };
        let (listed, created, ()) = tokio::join!(listing, creation, release);
        let (creation, _) =
            created.map_err(|error| format!("the creation failed after the listing: {error}"))?;
        let page = creation.original.page_id;
        assert!(
            listed?.is_empty(),
            "a reply from before the tab does not report it open"
        );
        assert!(manager.get_info(page.clone()).await.is_some());
        assert!(manager.is_agent_created(&page).await);

        // The prune grace (Issue 3) keeps a young agent-created entry a listing
        // missed; expire it here so this still proves the listing-number prune.
        {
            use std::time::{Duration, Instant};
            manager
                .state
                .lock()
                .await
                .created_at
                .insert(page.clone(), Instant::now() - Duration::from_secs(2));
        }
        tabs.resume.notify_one();
        assert!(manager.list().await?.is_empty());
        assert!(
            manager.get_info(page.clone()).await.is_none(),
            "a listing sent after the creation still prunes the closed tab"
        );
        assert_eq!(
            *detached
                .lock()
                .unwrap_or_else(|error| panic!("hook mutex poisoned: {error}")),
            [page],
            "only the later listing detached the page"
        );
        Ok(())
    }

    async fn wait_sent(
        connection: &HoldingConnection,
        method: &str,
        at_least: usize,
    ) -> Result<(), Box<dyn Error>> {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if connection.sent_count(method)? >= at_least {
                    return Ok::<(), String>(());
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .map_err(|_| format!("timed out waiting for {at_least} {method} sends"))??;
        Ok(())
    }

    /// Parallel opens (several agents sharing one browser, each told to fan out):
    /// creations are serialized, so a second `Browser.createTab` is not sent until
    /// the first creation has registered and read back its tab. Without the gate
    /// both creations are in flight at once and their register/readback steps race
    /// the shared registry, surfacing as `PageTargetChanged` mid-open.
    #[tokio::test]
    async fn concurrent_creations_are_serialized() -> Result<(), Box<dyn Error>> {
        use std::sync::Arc;
        let connection = Arc::new(HoldingConnection::new(
            TestConnection::new([
                (
                    "Browser.createTab",
                    json!({ "tab": tab_json(7, "target-7") }),
                ),
                (
                    "Browser.createTab",
                    json!({ "tab": tab_json(8, "target-8") }),
                ),
                (
                    "Browser.getTabInfo",
                    json!({ "tab": tab_json(7, "target-7") }),
                ),
                (
                    "Browser.getTabInfo",
                    json!({ "tab": tab_json(8, "target-8") }),
                ),
            ]),
            &["Browser.createTab"],
        ));
        let manager = Arc::new(PageManager::new(
            connection.clone(),
            PageManagerHooks::default(),
        ));
        let create = connection.hold("Browser.createTab")?;

        let first = tokio::spawn({
            let manager = manager.clone();
            async move { manager.new_page_info(NewPageOptions::default()).await }
        });
        let second = tokio::spawn({
            let manager = manager.clone();
            async move { manager.new_page_info(NewPageOptions::default()).await }
        });

        wait_sent(&connection, "Browser.createTab", 1).await?;
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert_eq!(
            connection.sent_count("Browser.createTab")?,
            1,
            "a second creation sent Browser.createTab while the first was in flight"
        );

        create.resume.notify_one();
        let (created_first, _) = first.await??;
        wait_sent(&connection, "Browser.createTab", 2).await?;
        create.resume.notify_one();
        let (created_second, _) = second.await??;

        assert_ne!(
            created_first.original.page_id, created_second.original.page_id,
            "each parallel open keeps its own page"
        );
        assert_ne!(
            created_first.original.target_id, created_second.original.target_id,
            "each parallel open keeps its own target"
        );
        assert!(
            manager
                .get_info(created_first.original.page_id.clone())
                .await
                .is_some()
        );
        assert!(
            manager
                .get_info(created_second.original.page_id.clone())
                .await
                .is_some()
        );
        Ok(())
    }
    /// Issue 3 prune grace: a listing that misses a just-created tab does not
    /// prune it within the arrival budget, but still does not report it open;
    /// once the grace has passed the same listing prunes it as closed.
    #[tokio::test]
    async fn prune_grace_keeps_a_young_agent_created_tab_a_listing_missed()
    -> Result<(), Box<dyn Error>> {
        use std::time::{Duration, Instant};
        let connection = TestConnection::new([
            (
                "Browser.createTab",
                json!({ "tab": tab_json(7, "target-7") }),
            ),
            (
                "Browser.getTabInfo",
                json!({ "tab": tab_json(7, "target-7") }),
            ),
            ("Browser.getTabs", json!({ "tabs": [] })),
            ("Browser.getTabs", json!({ "tabs": [] })),
        ]);
        let manager = PageManager::new(connection, PageManagerHooks::default());
        let page = manager.new_blank_page(NewPageOptions::default()).await?;

        // Mid-commit miss: unlisted in the reply, but the entry survives.
        assert!(manager.list().await?.is_empty());
        assert!(
            manager.get_info(page.clone()).await.is_some(),
            "the young agent-created entry must survive a missed listing"
        );

        manager
            .state
            .lock()
            .await
            .created_at
            .insert(page.clone(), Instant::now() - Duration::from_secs(2));
        assert!(manager.list().await?.is_empty());
        assert!(
            manager.get_info(page).await.is_none(),
            "past the grace, a missed listing prunes the closed tab"
        );
        Ok(())
    }

    /// The listing a tab watcher runs for another agent's open can rewrite a
    /// just-created tab's registry entry between registration and readback. When
    /// that listing's reply reports the same tab's placement less completely than
    /// the create reply (here: no windowId, with profile sidecar), the creation
    /// must still succeed: target+tab ownership never changed, and placement is
    /// admission metadata the owning view rechecks. Before the identity check
    /// this failed the open with `PageTargetChanged`.
    #[tokio::test]
    async fn a_listing_with_incomplete_placement_does_not_fail_a_creation_readback()
    -> Result<(), Box<dyn Error>> {
        use std::sync::Arc;
        let mut listed_tab = tab_json(7, "target-7");
        listed_tab["browserProfileId"] = json!("eng");
        listed_tab["liveBrowserContextId"] = json!("live-eng");
        if let Some(object) = listed_tab.as_object_mut() {
            object.remove("windowId");
        }

        let connection = Arc::new(HoldingConnection::new(
            TestConnection::new([
                (
                    "Browser.createTab",
                    json!({ "tab": tab_json(7, "target-7") }),
                ),
                (
                    "Browser.getTabInfo",
                    json!({ "tab": tab_json(7, "target-7") }),
                ),
                ("Browser.getTabs", json!({ "tabs": [listed_tab] })),
            ]),
            &["Browser.getTabInfo"],
        ));
        let manager = Arc::new(PageManager::new(
            connection.clone(),
            PageManagerHooks::default(),
        ));
        let readback = connection.hold("Browser.getTabInfo")?;

        let creation = tokio::spawn({
            let manager = manager.clone();
            async move { manager.new_page_info(NewPageOptions::default()).await }
        });
        // The creation has registered its tab and is awaiting its readback.
        wait_sent(&connection, "Browser.getTabInfo", 1).await?;

        // Another agent's listing lands in that window.
        let listed = manager.list().await?;
        assert_eq!(listed.len(), 1);
        assert_eq!(
            listed[0].window_id, None,
            "fixture: the listing reports this tab's placement incompletely"
        );
        assert_eq!(listed[0].target_id.0, "target-7");

        readback.resume.notify_one();
        let (created, tab) = creation.await??;
        assert_eq!(created.original.target_id.0, "target-7");
        assert_eq!(tab.tab_id.0, 7);
        assert!(
            manager
                .get_info(created.original.page_id.clone())
                .await
                .is_some(),
            "the created page stays registered after the listing"
        );
        Ok(())
    }

    /// Issue 7 wiring: with the open gate saturated (cap 1), a second open
    /// queues on the *gate* — before the creation lock and before any
    /// `Browser.createTab` is sent — and proceeds once the first creation
    /// completes. This is the layered order (permit -> creation lock) that
    /// keeps the two gates from inverting.
    #[tokio::test]
    async fn open_gate_queues_before_creation_when_saturated() -> Result<(), Box<dyn Error>> {
        use crate::open_gate::{OpenGate, OpenGateConfig};
        use std::sync::Arc;
        let connection = Arc::new(HoldingConnection::new(
            TestConnection::new([
                (
                    "Browser.createTab",
                    json!({ "tab": tab_json(7, "target-7") }),
                ),
                (
                    "Browser.createTab",
                    json!({ "tab": tab_json(8, "target-8") }),
                ),
                (
                    "Browser.getTabInfo",
                    json!({ "tab": tab_json(7, "target-7") }),
                ),
                (
                    "Browser.getTabInfo",
                    json!({ "tab": tab_json(8, "target-8") }),
                ),
            ]),
            &["Browser.createTab"],
        ));
        let mut manager = PageManager::new(connection.clone(), PageManagerHooks::default());
        manager.open_gate = OpenGate::new(OpenGateConfig {
            max_concurrent: 1,
            queue_timeout: std::time::Duration::from_secs(5),
            per_session_limit: 1,
        });
        let manager = Arc::new(manager);
        let create = connection.hold("Browser.createTab")?;

        let first = tokio::spawn({
            let manager = manager.clone();
            async move { manager.new_page_info(NewPageOptions::default()).await }
        });
        let second = tokio::spawn({
            let manager = manager.clone();
            async move { manager.new_page_info(NewPageOptions::default()).await }
        });

        wait_sent(&connection, "Browser.createTab", 1).await?;
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert_eq!(connection.sent_count("Browser.createTab")?, 1);
        let snap = manager.open_gate().snapshot();
        assert_eq!(snap.active, 1, "first creation holds the only permit");
        assert_eq!(
            snap.waiting, 1,
            "second open queues on the gate, not the creation lock"
        );

        create.resume.notify_one();
        let (created_first, _) = first.await??;
        wait_sent(&connection, "Browser.createTab", 2).await?;
        create.resume.notify_one();
        let (created_second, _) = second.await??;
        assert_ne!(
            created_first.original.page_id, created_second.original.page_id,
            "both opens complete with distinct pages once the slot frees"
        );
        Ok(())
    }

    /// Issue 7 wiring: a saturated gate with a short queue timeout fails the
    /// excess open with the typed `queue_timeout` text and sends no
    /// `Browser.createTab` for it — no target exists to orphan, unlike the
    /// `page_target_changed` failures this replaces under fan-out.
    #[tokio::test]
    async fn open_gate_timeout_is_typed_and_creates_no_target() -> Result<(), Box<dyn Error>> {
        use crate::open_gate::{OpenGate, OpenGateConfig};
        use std::sync::Arc;
        let connection = Arc::new(HoldingConnection::new(
            TestConnection::new([
                (
                    "Browser.createTab",
                    json!({ "tab": tab_json(7, "target-7") }),
                ),
                (
                    "Browser.getTabInfo",
                    json!({ "tab": tab_json(7, "target-7") }),
                ),
            ]),
            &["Browser.createTab"],
        ));
        let mut manager = PageManager::new(connection.clone(), PageManagerHooks::default());
        manager.open_gate = OpenGate::new(OpenGateConfig {
            max_concurrent: 1,
            queue_timeout: std::time::Duration::from_millis(50),
            per_session_limit: 1,
        });
        let manager = Arc::new(manager);
        let create = connection.hold("Browser.createTab")?;

        let first = tokio::spawn({
            let manager = manager.clone();
            async move { manager.new_page_info(NewPageOptions::default()).await }
        });
        wait_sent(&connection, "Browser.createTab", 1).await?;

        let timed_out = manager.new_page_info(NewPageOptions::default()).await;
        // Match rather than `expect_err`: `PageCreation` is not `Debug`.
        let err = match timed_out {
            Ok(_) => panic!("saturated gate must time out the excess open"),
            Err(err) => err,
        };
        assert!(
            err.to_string().contains("queue_timeout"),
            "typed queue_timeout expected, got: {err}"
        );
        assert_eq!(
            connection.sent_count("Browser.createTab")?,
            1,
            "the timed-out open created no target"
        );

        create.resume.notify_one();
        let _ = first.await??;
        Ok(())
    }

    /// Regression (agent34, Issue 12): a tab the browser created whose
    /// readiness readbacks never answer must be closed again, not left as an
    /// ownerless about:blank no handle was ever handed out for.
    #[tokio::test]
    async fn failed_creation_closes_its_tab() -> Result<(), Box<dyn Error>> {
        use crate::testing::cdp_error;
        let mut responses = vec![(
            "Browser.createTab",
            json!({ "tab": tab_json(7, "target-7") }),
        )];
        for _ in 0..crate::timeouts::NEW_PAGE_ANSWERS_ATTEMPTS {
            responses.push(("Browser.getTabInfo", cdp_error("no such tab")));
        }
        responses.push(("Browser.closeTab", json!({})));
        let connection = TestConnection::new(responses);
        let manager = PageManager::new(connection.clone(), PageManagerHooks::default());

        let result = manager.new_blank_page(NewPageOptions::default()).await;
        assert!(result.is_err(), "the unanswered creation fails: {result:?}");
        let calls = connection.calls()?;
        let closes: Vec<_> = calls
            .iter()
            .filter(|call| call.method == "Browser.closeTab")
            .collect();
        assert_eq!(closes.len(), 1, "the created tab is closed: {calls:?}");
        assert_eq!(closes[0].params, json!({ "tabId": 7 }));
        assert!(
            manager.known_page_ids().await.is_empty(),
            "no registry entry remains for the closed tab"
        );
        Ok(())
    }
    /// Issue 3 restore: an incarnation pruned mid-load and re-listed under a
    /// fresh page id collapses back under its original id; a same-id entry on
    /// a different target is still refused.
    #[tokio::test]
    async fn restore_incarnation_collapses_a_relisted_duplicate_under_the_original_id()
    -> Result<(), Box<dyn Error>> {
        let connection = TestConnection::new([
            (
                "Browser.getTabs",
                json!({ "tabs": [tab_json(7, "target-7")] }),
            ),
            (
                "Browser.getTabs",
                json!({ "tabs": [tab_json(7, "target-7")] }),
            ),
        ]);
        let manager = PageManager::new(connection, PageManagerHooks::default());
        let original = manager.list().await?.remove(0);

        // Simulate the prune: entry and its bookkeeping gone.
        {
            let mut state = manager.state.lock().await;
            state.pages.remove(&original.page_id);
            state.fresh_as_of.remove(&original.page_id);
        }
        // The tab reappears in a listing under a newly allocated page id.
        let duplicate = manager.list().await?.remove(0);
        assert_ne!(duplicate.page_id, original.page_id);

        let restored = manager
            .restore_incarnation(crate::pages::PageInfo {
                page_id: original.page_id.clone(),
                ..duplicate.clone()
            })
            .await?;
        assert_eq!(restored.page_id, original.page_id);
        assert_eq!(
            manager.get_info_by_tab(crate::TabId(7)).await,
            Some(restored.clone())
        );
        assert_eq!(manager.known_page_ids().await.len(), 1);

        // Same page id, different target: refused, entry untouched.
        let swapped = crate::pages::PageInfo {
            target_id: crate::TargetId("replacement".into()),
            ..restored.clone()
        };
        let refused = manager.restore_incarnation(swapped).await;
        assert!(
            matches!(
                refused,
                Err(crate::CoreError::Target(
                    crate::TargetError::PageTargetChanged(_)
                ))
            ),
            "{refused:?}"
        );
        assert_eq!(manager.get_info(original.page_id).await, Some(restored));
        Ok(())
    }
}
