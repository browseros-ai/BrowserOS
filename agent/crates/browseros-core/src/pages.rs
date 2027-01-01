use crate::{
    BrowserContextId, BrowserProfileId, CoreError, PageId, ProtocolSession, SessionId, TabId,
    TargetError, TargetId, WindowId,
    connection::{CdpConnection, EXCLUDED_URL_PREFIXES, EpochGuard},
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

    /// Stable tab identity: the page, its current native target and the tab behind them.
    /// Placement (window, profile, context) can be reported incompletely by a concurrent
    /// listing while ownership is unchanged, so creation-local checks use this instead of
    /// full placement; admission downstream still validates placement.
    pub(crate) fn same_tab(&self, other: &Self) -> bool {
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
struct AttachedSession {
    session_id: SessionId,
    recheck: bool,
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
    /// Serializes tab creation across every view sharing this registry: from the native create
    /// reply until the new tab is registered (unbound creation also holds it through the
    /// readback and group add). Navigation is never behind it, so parallel opens queue only for
    /// creation and then load in parallel. Without it, concurrent creations interleave their
    /// create/register/readback steps with listings and can fail a just-registered tab
    /// `PageTargetChanged` (#4027).
    creation: Mutex<()>,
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
            creation: Mutex::new(()),
        }
    }

    /// Holds creation's turn on this registry. Callers keep it only through tab creation and
    /// registration; navigation and every other operation stay parallel.
    pub(crate) async fn creation_turn(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.creation.lock().await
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
                let info = state.pages.remove(&page_id);
                if let Some(info) = info {
                    state.sessions.remove(&info.target_id);
                    state.agent_created.remove(&page_id);
                    state.fresh_as_of.remove(&page_id);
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
        self.get_session_admitted_prefetched_with_epoch(page_id, None, admission, guard, true)
            .await
    }

    /// Acquisition with the first `Browser.getTabInfo` read already performed by the caller's
    /// admission pass. The prefetched incarnation still goes through `admission.admit` before
    /// attachment; a target replacement during attachment consumes the single retry with a
    /// fresh read, exactly as for an unprefetched acquisition. With `recheck_cached` false the
    /// caller has already refreshed the tab after its scope pass, so a cached attachment (no
    /// native attach and no transfer interception awaited) needs no second tab read.
    pub(crate) async fn get_session_admitted_prefetched_with_epoch(
        &self,
        page_id: PageId,
        mut prefetched: Option<PageInfo>,
        admission: &dyn PageAdmission,
        guard: Option<crate::connection::EpochGuard>,
        recheck_cached: bool,
    ) -> Result<PageSession, CoreError> {
        for _ in 0..2 {
            let before = match prefetched.take() {
                Some(before) => before,
                None => self
                    .refresh_with_epoch(page_id.clone(), guard.clone())
                    .await?
                    .ok_or_else(|| CoreError::UnknownPage(page_id.clone()))?,
            };
            admission.admit(&before)?;
            let attached = self
                .attach_with_epoch_outcome(before.target_id.clone(), page_id.clone(), guard.clone())
                .await?;
            if !attached.recheck && !recheck_cached {
                admission.admit(&before)?;
                return Ok(PageSession {
                    target_id: before.target_id,
                    session_id: attached.session_id.clone(),
                    session: ProtocolSession::for_session(self.cdp.clone(), attached.session_id)
                        .with_epoch_guard(guard),
                    url: before.url,
                });
            }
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
                session_id: attached.session_id.clone(),
                session: ProtocolSession::for_session(self.cdp.clone(), attached.session_id)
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
                // A listing started before this apply may carry the pre-refresh tab state (for
                // example a target the tab has since left); it must neither prune nor rewrite
                // this entry. Only a listing started after this point may.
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
        self.ensure_connected().await?;
        // Hold creation's turn through registration, readback and grouping. The response is
        // the browser's only create receipt for this tab; no other creation may interleave a
        // listing or readback between that reply and this tab's registration.
        let _creation = self.creation.lock().await;
        let epoch = self.cdp.connection_epoch();
        let root = ProtocolSession::root(self.cdp.clone());
        let mut params = serde_json::Map::new();
        params.insert("url".to_string(), Value::String(BLANK_URL.to_string()));
        if let Some(context) = opts.browser_context_id {
            params.insert("browserContextId".to_string(), Value::String(context.0));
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
        let Some(mut tab) = tab else {
            // No caller received a page to close. Release only the target
            // we created, even if the native tab id has since been reused.
            let _: Result<Value, _> = root
                .send(
                    "Browser.closeTab",
                    json!({"targetId": creation.original.target_id.as_str()}),
                )
                .await;
            return Err(CoreError::Message(format!(
                "Tab {tab_id} not found after creation"
            )));
        };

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
        // A listing can also report the same tab with placement less completely filled in
        // (window omitted): stable tab identity is unchanged, so the creation reply's
        // placement replaces that partial listing instead of failing creation.
        if let Some(current) = state.pages.get(&page_id)
            && !original.same_tab(current)
        {
            return Err(TargetError::PageTargetChanged(page_id).into());
        }
        state.pages.insert(page_id.clone(), original.clone());
        state.agent_created.insert(page_id.clone());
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
    async fn publish_created_readback(
        &self,
        creation: &PageCreation,
        fresh: &PageInfo,
    ) -> Result<(), CoreError> {
        let mut state = self.state.lock().await;
        creation.guard.check(self.cdp.as_ref())?;
        if !creation.original.same_tab(fresh)
            || state
                .pages
                .get(&creation.original.page_id)
                .is_none_or(|current| !creation.original.same_tab(current))
        {
            return Err(TargetError::PageTargetChanged(creation.original.page_id.clone()).into());
        }
        // Listings answered before this readback may describe the tab's pre-creation state;
        // they may not prune or overwrite what the readback just published.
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
        Ok(self
            .attach_with_epoch_outcome(target_id, page_id, guard)
            .await?
            .session_id)
    }

    /// `recheck` is true when attachment performed native work or an awaited interception:
    /// the acquisition must refresh the tab again after this boundary. A cached attachment
    /// with nothing awaited returns false so the caller can reuse its post-scope tab read.
    async fn attach_with_epoch_outcome(
        &self,
        target_id: TargetId,
        page_id: PageId,
        guard: Option<crate::connection::EpochGuard>,
    ) -> Result<AttachedSession, CoreError> {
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
            let mut recheck = false;
            if owned && let Some(transfers) = &self.file_transfers {
                let session = ProtocolSession::for_session(self.cdp.clone(), cached.clone())
                    .with_epoch_guard(guard.clone());
                let (_, touched) = transfers.intercept_work(&session).await?;
                recheck = touched;
            }
            return Ok(AttachedSession {
                session_id: cached,
                recheck,
            });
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
        Ok(AttachedSession {
            session_id,
            recheck: true,
        })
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
        let mut state = self.state.lock().await;
        let prior = state
            .pages
            .get(&page_id)
            .map(|info| (info.window_id, info.target_id.clone()));
        let updated = page_info_from_tab(
            page_id.clone(),
            tab,
            prior.as_ref().and_then(|(window, _)| *window),
        );
        if let Some((_, old_target)) = &prior
            && updated.target_id != *old_target
        {
            state.sessions.remove(old_target);
        }
        // A move reply is newer than any listing already in flight; a listing answered before
        // the move may not rewrite the entry back into the old window.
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
    struct Hold {
        method: &'static str,
        sent: tokio::sync::Notify,
        resume: tokio::sync::Notify,
    }

    impl HoldingConnection {
        fn new(inner: std::sync::Arc<TestConnection>, methods: &[&'static str]) -> Self {
            let holds = methods
                .iter()
                .map(|&method| Hold {
                    method,
                    sent: tokio::sync::Notify::new(),
                    resume: tokio::sync::Notify::new(),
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
                hold.sent.notify_one();
                hold.resume.notified().await;
            }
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

    /// A listing whose reply was answered before a refresh must not rewrite the refreshed
    /// entry back to the pre-refresh target: refresh stamps the entry as newer than every
    /// listing already in flight (#4027/#4030).
    #[tokio::test]
    async fn stale_listing_cannot_overwrite_a_refreshed_entry() -> Result<(), Box<dyn Error>> {
        use std::sync::Arc;
        let connection = Arc::new(HoldingConnection::new(
            TestConnection::new([
                (
                    "Browser.getTabs",
                    json!({ "tabs": [tab_json(7, "target-old")] }),
                ),
                (
                    "Browser.getTabInfo",
                    json!({ "tab": tab_json(7, "target-new") }),
                ),
                (
                    "Browser.getTabs",
                    json!({ "tabs": [tab_json(7, "target-old")] }),
                ),
            ]),
            &["Browser.getTabs", "Browser.getTabInfo"],
        ));
        let manager = Arc::new(PageManager::new(
            connection.clone(),
            PageManagerHooks::default(),
        ));
        let tabs = connection.hold("Browser.getTabs")?;
        let tab_info = connection.hold("Browser.getTabInfo")?;

        let initial = tokio::spawn({
            let manager = Arc::clone(&manager);
            async move { manager.list().await }
        });
        tabs.sent.notified().await;
        tabs.resume.notify_one();
        let page = initial.await??.remove(0);
        assert_eq!(page.target_id.0, "target-old");

        // The stale listing is sent now (it receives the next number) but its reply is held.
        let stale_listing = tokio::spawn({
            let manager = Arc::clone(&manager);
            async move { manager.list().await }
        });
        tabs.sent.notified().await;
        let refresh = tokio::spawn({
            let manager = Arc::clone(&manager);
            let page_id = page.page_id.clone();
            async move { manager.refresh(page_id).await }
        });
        tab_info.sent.notified().await;
        tab_info.resume.notify_one();
        let refreshed = refresh.await??.ok_or("refreshed entry missing")?;
        assert_eq!(refreshed.target_id.0, "target-new");
        tabs.resume.notify_one();
        let listed = stale_listing.await??;
        assert_eq!(listed.len(), 1);
        assert_eq!(
            listed[0].target_id.0, "target-new",
            "a stale reply reported the old target"
        );
        let stored = manager
            .get_info(page.page_id.clone())
            .await
            .ok_or("refreshed entry missing")?;
        assert_eq!(
            stored.target_id.0, "target-new",
            "a stale listing overwrote the refreshed entry"
        );
        Ok(())
    }

    /// A concurrent listing reporting the same tab with incomplete placement (no window)
    /// must not fail the creation that owns it: identity is the stable tab, and the creation
    /// reply fills the remaining placement fields in (#4027).
    #[tokio::test]
    async fn incomplete_placement_listing_does_not_fail_creation_readback()
    -> Result<(), Box<dyn Error>> {
        let mut incomplete = tab_json(7, "target-7");
        incomplete
            .as_object_mut()
            .ok_or("tab object")?
            .remove("windowId");
        let connection = TestConnection::new([
            ("Browser.getTabs", json!({ "tabs": [incomplete] })),
            (
                "Browser.createTab",
                json!({ "tab": tab_json(7, "target-7") }),
            ),
            (
                "Browser.getTabInfo",
                json!({ "tab": tab_json(7, "target-7") }),
            ),
        ]);
        let manager = PageManager::new(connection, PageManagerHooks::default());
        let listed = manager.list().await?;
        let page = listed.first().ok_or("listed page missing")?;
        assert!(page.window_id.is_none(), "fixture omitted placement");

        let (creation, readback) = manager
            .new_page_info(NewPageOptions::default())
            .await
            .map_err(|error| format!("creation failed after partial listing: {error}"))?;
        assert_eq!(creation.original.page_id, page.page_id);
        assert_eq!(creation.original.window_id, Some(crate::WindowId(3)));
        assert_eq!(readback.window_id, Some(crate::WindowId(3)));
        let stored = manager
            .get_info(page.page_id.clone())
            .await
            .ok_or("created entry missing")?;
        assert_eq!(stored.window_id, Some(crate::WindowId(3)));
        assert!(manager.is_agent_created(&page.page_id).await);
        Ok(())
    }

    /// Concurrent creations queue on the shared registry's creation turn: the second
    /// `Browser.createTab` is not sent until the first creation has finished its readback.
    #[tokio::test]
    async fn concurrent_creations_hold_the_registry_turn_through_readback()
    -> Result<(), Box<dyn Error>> {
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
            &["Browser.createTab", "Browser.getTabInfo"],
        ));
        let manager = Arc::new(PageManager::new(
            connection.clone(),
            PageManagerHooks::default(),
        ));
        let create = connection.hold("Browser.createTab")?;
        let readback = connection.hold("Browser.getTabInfo")?;

        let first = tokio::spawn({
            let manager = Arc::clone(&manager);
            async move { manager.new_page_info(NewPageOptions::default()).await }
        });
        create.sent.notified().await;
        create.resume.notify_one();
        readback.sent.notified().await;

        let second = tokio::spawn({
            let manager = Arc::clone(&manager);
            async move { manager.new_page_info(NewPageOptions::default()).await }
        });
        // The first creation still owns the turn while awaiting its readback: no second
        // createTab may be sent yet.
        assert!(
            tokio::time::timeout(
                std::time::Duration::from_millis(100),
                create.sent.notified()
            )
            .await
            .is_err(),
            "second creation started while the first still held the creation turn"
        );
        readback.resume.notify_one();
        let (first_creation, _) = first.await??;
        assert_eq!(first_creation.original.tab_id, crate::TabId(7));

        tokio::time::timeout(std::time::Duration::from_secs(1), create.sent.notified())
            .await
            .map_err(|err| format!("second creation never sent createTab: {err}"))?;
        create.resume.notify_one();
        tokio::time::timeout(std::time::Duration::from_secs(1), readback.sent.notified())
            .await
            .map_err(|err| format!("second creation never sent readback: {err}"))?;
        readback.resume.notify_one();
        let (second_creation, _) = second.await??;
        assert_eq!(second_creation.original.tab_id, crate::TabId(8));
        Ok(())
    }
}
