use crate::{
    clock::now_epoch_ms, db::SessionTabLedger, error::AppResult, services::sessions::PageOwnership,
};
use browseros_cdp::{CdpEvent, browser};
use browseros_core::{BrowserSession, TabId};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    future::Future,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::sync::{Mutex, RwLock};
use tokio::time::Instant;
use tracing::warn;

const NO_EPOCH: u64 = u64::MAX;
// Retain destroyed tab-to-target mappings for late recorder batches that still need attribution.
const GRACE_MS: u64 = 5 * 60 * 1_000;

type TargetClaimReleaser = Arc<dyn Fn(String) -> BoxFuture<'static, AppResult<()>> + Send + Sync>;
/// Gets the opened tab's openers, nearest first, then its tab id and target id.
type TabOwnerInheritor = Arc<
    dyn Fn(Option<Arc<BrowserSession>>, Vec<i64>, i64, String) -> BoxFuture<'static, AppResult<()>>
        + Send
        + Sync,
>;
/// Browser.getTabs can list a tab a moment after its target is created.
const OPENED_TAB_LIST_ATTEMPTS: usize = 5;
const OPENED_TAB_LIST_RETRY: Duration = Duration::from_millis(100);
const MAX_OPENER_CHAIN: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
struct TabIdentity {
    tab_id: i64,
    target_id: String,
}

impl TabIdentity {
    fn new(tab_id: i64, target_id: impl Into<String>) -> Self {
        Self {
            tab_id,
            target_id: target_id.into(),
        }
    }
}

#[derive(Default)]
struct TargetMaps {
    target_by_tab: HashMap<i64, String>,
    tab_by_target: HashMap<String, i64>,
    /// Chrome never reuses tab ids within a browser session, so live entries
    /// cannot alias these destroyed entries; lookups still prefer live.
    recently_destroyed: HashMap<i64, RecentlyDestroyed>,
    /// A popup's own popup can open before the first popup is claimed, so an opened tab
    /// looks past an unclaimed opener to the opener's opener.
    opener_by_tab: HashMap<i64, i64>,
    /// Live host-reserved tabs (e.g. consent tabs) and every popup opened from them.
    host_reserved: HashSet<i64>,
    /// Recently destroyed host-reserved tabs kept across the grace window so late post-close
    /// recording batches are still dropped.
    recently_destroyed_reserved: HashMap<i64, Instant>,
}

struct RecentlyDestroyed {
    target_id: String,
    destroyed_at: Instant,
}

/// Maintains the Chrome tab id to stable CDP target id identity boundary.
pub struct TabRegistry {
    maps: RwLock<TargetMaps>,
    current_epoch: AtomicU64,
    ready_epoch: AtomicU64,
    rebuild: Mutex<()>,
    release_target_claims: TargetClaimReleaser,
    inherit_tab_owner: TabOwnerInheritor,
}

impl TabRegistry {
    #[must_use]
    pub fn new(session_tabs: Arc<SessionTabLedger>, ownership: Arc<PageOwnership>) -> Arc<Self> {
        let release_session_tabs = session_tabs.clone();
        Self::new_with_callbacks(
            Arc::new(move |target_id| {
                release_session_tabs.enqueue_release_claims_for_target(target_id);
                Box::pin(async { Ok(()) })
            }),
            Arc::new(move |session, openers: Vec<i64>, tab_id, target_id| {
                session_tabs.enqueue_inherit_tab_ownership(
                    openers[0],
                    tab_id,
                    target_id,
                    now_epoch_ms() - 1_000,
                );
                let ownership = ownership.clone();
                Box::pin(async move {
                    if let Some(session) = session {
                        inherit_page_owner(&session, &ownership, &openers, tab_id).await;
                    }
                    Ok(())
                })
            }),
        )
    }

    #[cfg(test)]
    fn new_with_releaser(release_target_claims: TargetClaimReleaser) -> Arc<Self> {
        Self::new_with_callbacks(
            release_target_claims,
            Arc::new(|_, _, _, _| Box::pin(async { Ok(()) })),
        )
    }

    fn new_with_callbacks(
        release_target_claims: TargetClaimReleaser,
        inherit_tab_owner: TabOwnerInheritor,
    ) -> Arc<Self> {
        Arc::new(Self {
            maps: RwLock::new(TargetMaps::default()),
            current_epoch: AtomicU64::new(NO_EPOCH),
            ready_epoch: AtomicU64::new(NO_EPOCH),
            rebuild: Mutex::new(()),
            release_target_claims,
            inherit_tab_owner,
        })
    }

    /// Marks `tab_id` (and any already-known descendants) as reserved by the host so recordings
    /// and session tab inheritance drop it and its popups.
    pub async fn reserve_for_host(&self, tab_id: i64) {
        let mut maps = self.maps.write().await;
        maps.host_reserved.insert(tab_id);
        propagate_host_reserved(&mut maps);
    }

    /// Returns all live tab ids opened (directly or transitively) from `root_tab_id`.
    pub async fn descendants_of(&self, root_tab_id: i64) -> Vec<i64> {
        let maps = self.maps.read().await;
        let mut visited = HashSet::from([root_tab_id]);
        let mut descendants = Vec::new();
        loop {
            let mut added = false;
            for (&tab, &opener) in &maps.opener_by_tab {
                if visited.contains(&opener) && visited.insert(tab) {
                    descendants.push(tab);
                    added = true;
                }
            }
            if !added {
                break;
            }
        }
        descendants
    }

    /// Whether `tab_id` (or any opener in its chain, or a recently closed reserved tab) is
    /// host-reserved and must never be recorded.
    pub async fn is_host_reserved(&self, tab_id: i64) -> bool {
        let maps = self.maps.read().await;
        if maps.host_reserved.contains(&tab_id) {
            return true;
        }
        if maps
            .recently_destroyed_reserved
            .get(&tab_id)
            .is_some_and(|&at| at.elapsed() < Duration::from_millis(GRACE_MS))
        {
            return true;
        }
        let mut current = tab_id;
        for _ in 0..MAX_OPENER_CHAIN {
            let Some(&opener) = maps.opener_by_tab.get(&current) else {
                return false;
            };
            if maps.host_reserved.contains(&opener)
                || maps
                    .recently_destroyed_reserved
                    .get(&opener)
                    .is_some_and(|&at| at.elapsed() < Duration::from_millis(GRACE_MS))
            {
                return true;
            }
            if opener == current {
                return false;
            }
            current = opener;
        }
        false
    }

    /// Subscribes to target lifecycle events and seeds the map from live tabs.
    pub async fn observe_session(
        self: &Arc<Self>,
        session: Arc<BrowserSession>,
        epoch: u64,
    ) -> anyhow::Result<()> {
        let previous = self.current_epoch.swap(epoch, Ordering::SeqCst);
        if previous != NO_EPOCH && previous != epoch {
            let mut maps = self.maps.write().await;
            maps.host_reserved.clear();
            maps.recently_destroyed_reserved.clear();
        }
        let mut events = session.cdp_events();
        let seed_result = self.rebuild_from_session(&session, epoch, false).await;
        let map = self.clone();
        tokio::spawn(async move {
            loop {
                if map.current_epoch.load(Ordering::SeqCst) != epoch {
                    return;
                }
                match events.recv().await {
                    Ok(event) => {
                        map.handle_session_event(Some(&session), epoch, &event)
                            .await
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                        warn!(
                            epoch,
                            skipped, "tab target event listener lagged; rebuilding"
                        );
                        // Resubscribe before the snapshot so only events concurrent with the rebuild replay over it.
                        events = session.cdp_events();
                        if let Err(error) = map.rebuild_from_session(&session, epoch, true).await {
                            warn!(epoch, error = %error, "failed to rebuild tab target map");
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                }
            }
        });
        seed_result
    }

    /// Seeds the map without subscribing to events.
    ///
    /// [`Self::observe_session`] both subscribes and seeds, and its listener lives
    /// until the epoch changes, so calling it to retry a failed seed on the same
    /// epoch leaves one listener per attempt subscribed to the same events. A retry
    /// wants only the seeding half.
    pub async fn reseed(&self, session: &BrowserSession, epoch: u64) -> anyhow::Result<()> {
        self.rebuild_from_session(session, epoch, false).await
    }

    #[must_use]
    pub fn is_ready(&self, epoch: u64) -> bool {
        self.ready_epoch.load(Ordering::SeqCst) == epoch
    }

    /// Resolves a tab id, rebuilding after reconnect and using Browser.getTabInfo on a miss.
    pub async fn resolve(
        &self,
        tab_id: i64,
        session: Option<Arc<BrowserSession>>,
        epoch: u64,
    ) -> Option<String> {
        let session = session?;
        if self.ready_epoch.load(Ordering::SeqCst) != epoch
            && let Err(error) = self.rebuild_from_session(&session, epoch, false).await
        {
            warn!(epoch, error = %error, "failed to rebuild tab target map before lookup");
        }
        self.resolve_with(tab_id, |tab_id| async move {
            let value = session
                .cdp("Browser.getTabInfo", json!({ "tabId": tab_id }), None)
                .await
                .ok()?;
            let result = serde_json::from_value::<browser::GetTabInfoResult>(value).ok()?;
            Some(TabIdentity::new(result.tab.tab_id, result.tab.target_id))
        })
        .await
    }

    pub async fn tab_for_target(&self, target_id: &str) -> Option<i64> {
        self.maps.read().await.tab_by_target.get(target_id).copied()
    }

    async fn target_for_tab_cached(&self, tab_id: i64) -> Option<String> {
        let mut maps = self.maps.write().await;
        if let Some(target_id) = maps.target_by_tab.get(&tab_id) {
            return Some(target_id.clone());
        }
        prune_recently_destroyed(&mut maps, Instant::now());
        maps.recently_destroyed
            .get(&tab_id)
            .map(|entry| entry.target_id.clone())
    }

    async fn resolve_with<F, Fut>(&self, tab_id: i64, fallback: F) -> Option<String>
    where
        F: FnOnce(i64) -> Fut,
        Fut: Future<Output = Option<TabIdentity>>,
    {
        if let Some(target_id) = self.target_for_tab_cached(tab_id).await {
            return Some(target_id);
        }
        let identity = fallback(tab_id).await?;
        let target_id = identity.target_id.clone();
        self.upsert(identity).await;
        Some(target_id)
    }

    async fn rebuild_from_session(
        &self,
        session: &BrowserSession,
        epoch: u64,
        force: bool,
    ) -> anyhow::Result<()> {
        let _guard = self.rebuild.lock().await;
        if !force && self.ready_epoch.load(Ordering::SeqCst) == epoch {
            return Ok(());
        }
        session
            .cdp(
                "Target.setDiscoverTargets",
                json!({ "discover": true }),
                None,
            )
            .await?;
        let value = session.cdp("Browser.getTabs", json!({}), None).await?;
        let result = serde_json::from_value::<browser::GetTabsResult>(value)?;
        if self.current_epoch.load(Ordering::SeqCst) != epoch {
            return Ok(());
        }
        self.rebuild_from_tabs(
            epoch,
            result
                .tabs
                .into_iter()
                .map(|tab| TabIdentity::new(tab.tab_id, tab.target_id))
                .collect(),
        )
        .await;
        Ok(())
    }

    async fn rebuild_from_tabs(&self, epoch: u64, tabs: Vec<TabIdentity>) {
        if self.current_epoch.load(Ordering::SeqCst) != NO_EPOCH
            && self.current_epoch.load(Ordering::SeqCst) != epoch
        {
            return;
        }
        self.current_epoch.store(epoch, Ordering::SeqCst);
        let live_targets = tabs
            .iter()
            .map(|tab| tab.target_id.as_str())
            .collect::<std::collections::HashSet<_>>();
        let stale_targets = {
            let mut maps = self.maps.write().await;
            let now = Instant::now();
            prune_recently_destroyed(&mut maps, now);
            let stale = maps
                .tab_by_target
                .iter()
                .filter(|(target_id, _)| !live_targets.contains(target_id.as_str()))
                .map(|(target_id, tab_id)| (*tab_id, target_id.clone()))
                .collect::<Vec<_>>();
            for (tab_id, target_id) in &stale {
                maps.recently_destroyed.insert(
                    *tab_id,
                    RecentlyDestroyed {
                        target_id: target_id.clone(),
                        destroyed_at: now,
                    },
                );
                if maps.host_reserved.remove(tab_id) {
                    maps.recently_destroyed_reserved.insert(*tab_id, now);
                }
            }
            maps.target_by_tab.clear();
            maps.tab_by_target.clear();
            let live_tabs = tabs
                .iter()
                .map(|tab| tab.tab_id)
                .collect::<std::collections::HashSet<_>>();
            maps.opener_by_tab
                .retain(|tab_id, _| live_tabs.contains(tab_id));
            stale
                .into_iter()
                .map(|(_, target_id)| target_id)
                .collect::<Vec<_>>()
        };
        for tab in tabs {
            self.upsert(tab).await;
        }
        self.ready_epoch.store(epoch, Ordering::SeqCst);
        for target_id in stale_targets {
            self.release_claims(target_id);
        }
    }

    async fn upsert(&self, identity: TabIdentity) {
        let mut maps = self.maps.write().await;
        if let Some(previous_target) = maps
            .target_by_tab
            .insert(identity.tab_id, identity.target_id.clone())
            && previous_target != identity.target_id
        {
            maps.tab_by_target.remove(&previous_target);
        }
        if let Some(previous_tab) = maps
            .tab_by_target
            .insert(identity.target_id.clone(), identity.tab_id)
            && previous_tab != identity.tab_id
        {
            maps.target_by_tab.remove(&previous_tab);
        }
    }

    #[cfg(test)]
    async fn handle_event(&self, epoch: u64, event: &CdpEvent) {
        self.handle_session_event(None, epoch, event).await;
    }

    async fn handle_session_event(
        &self,
        session: Option<&Arc<BrowserSession>>,
        epoch: u64,
        event: &CdpEvent,
    ) {
        if self.current_epoch.load(Ordering::SeqCst) != epoch {
            return;
        }
        match event.method.as_str() {
            "Target.targetCreated" | "Target.targetInfoChanged" => {
                let Some(info) = event.params.get("targetInfo") else {
                    return;
                };
                if info.get("type").and_then(Value::as_str) != Some("page") {
                    return;
                }
                let Some(tab_id) = info.get("tabId").and_then(Value::as_i64) else {
                    return;
                };
                let Some(target_id) = info.get("targetId").and_then(Value::as_str) else {
                    return;
                };
                let opener_tab_id = if event.method == "Target.targetCreated" {
                    let opener_id = info.get("openerId").and_then(Value::as_str);
                    match opener_id {
                        Some(opener_id) => self.tab_for_target(opener_id).await,
                        None => None,
                    }
                } else {
                    None
                };
                self.upsert(TabIdentity::new(tab_id, target_id)).await;
                if let Some(opener_tab_id) = opener_tab_id
                    && opener_tab_id != tab_id
                {
                    let (openers, reserved) = self.record_opener(tab_id, opener_tab_id).await;
                    if !reserved {
                        self.inherit_owner(
                            session.cloned(),
                            openers,
                            tab_id,
                            target_id.to_string(),
                        );
                    }
                }
            }
            "Target.targetDestroyed" => {
                if let Some(target_id) = event.params.get("targetId").and_then(Value::as_str) {
                    self.remove(target_id).await;
                }
            }
            _ => {}
        }
    }

    async fn remove(&self, target_id: &str) {
        let mut maps = self.maps.write().await;
        if let Some(tab_id) = maps.tab_by_target.remove(target_id) {
            maps.target_by_tab.remove(&tab_id);
            maps.opener_by_tab.remove(&tab_id);
            let now = Instant::now();
            prune_recently_destroyed(&mut maps, now);
            maps.recently_destroyed.insert(
                tab_id,
                RecentlyDestroyed {
                    target_id: target_id.to_string(),
                    destroyed_at: now,
                },
            );
            if maps.host_reserved.remove(&tab_id) {
                maps.recently_destroyed_reserved.insert(tab_id, now);
            }
        }
        drop(maps);
        self.release_claims(target_id.to_string());
    }

    fn release_claims(&self, target_id: String) {
        let release = self.release_target_claims.clone();
        tokio::spawn(async move {
            if let Err(error) = release(target_id.clone()).await {
                warn!(target_id, error = %error, "failed to release claims for destroyed target");
            }
        });
    }

    /// Records `opener_tab_id` as the opener of `tab_id`, propagates host reservation across
    /// the opener chain, and returns `(openers, is_host_reserved)`.
    async fn record_opener(&self, tab_id: i64, opener_tab_id: i64) -> (Vec<i64>, bool) {
        let mut maps = self.maps.write().await;
        maps.opener_by_tab.insert(tab_id, opener_tab_id);
        let mut openers = vec![opener_tab_id];
        while openers.len() < MAX_OPENER_CHAIN {
            let Some(&next) = openers.last().and_then(|tab| maps.opener_by_tab.get(tab)) else {
                break;
            };
            if next == tab_id || openers.contains(&next) {
                break;
            }
            openers.push(next);
        }
        let reserved = maps.host_reserved.contains(&tab_id)
            || openers
                .iter()
                .any(|opener| maps.host_reserved.contains(opener));
        if reserved {
            maps.host_reserved.insert(tab_id);
            propagate_host_reserved(&mut maps);
        }
        (openers, reserved)
    }

    fn inherit_owner(
        &self,
        session: Option<Arc<BrowserSession>>,
        openers: Vec<i64>,
        tab_id: i64,
        target_id: String,
    ) {
        let inherit = self.inherit_tab_owner.clone();
        tokio::spawn(async move {
            let opener_tab_id = openers[0];
            if let Err(error) = inherit(session, openers, tab_id, target_id.clone()).await {
                warn!(
                    opener_tab_id,
                    tab_id,
                    target_id,
                    error = %error,
                    "failed to inherit popup tab ownership"
                );
            }
        });
    }
}

/// A tab a page opens (a target=_blank link, window.open) joins the owner of the nearest
/// owned tab in its opener chain, so `tabs` and the close notice read it as that agent's
/// rather than the user's. A tab opened from a user's tab stays the user's, and an existing
/// claim is kept.
async fn inherit_page_owner(
    session: &BrowserSession,
    ownership: &PageOwnership,
    openers: &[i64],
    tab_id: i64,
) {
    let opened = TabId(tab_id);
    let mut tabs = openers.iter().copied().map(TabId).collect::<Vec<_>>();
    tabs.push(opened);
    for _ in 0..OPENED_TAB_LIST_ATTEMPTS {
        let pages = match session.pages.resolve_tab_ids(&tabs).await {
            Ok(pages) => pages,
            Err(error) => {
                warn!(tab_id, error = %error, "failed to list tabs for an opened tab's owner");
                return;
            }
        };
        let mut owner = None;
        for opener in &tabs[..openers.len()] {
            if let Some(page) = pages.get(opener)
                && let Some(found) = ownership.owner_of_page(page).await
            {
                owner = Some(found);
                break;
            }
        }
        let Some(owner) = owner else {
            return;
        };
        if let Some(opened_page) = pages.get(&opened) {
            ownership
                .claim_page_if_unowned(owner, opened_page.clone())
                .await;
            return;
        }
        tokio::time::sleep(OPENED_TAB_LIST_RETRY).await;
    }
}

fn propagate_host_reserved(maps: &mut TargetMaps) {
    loop {
        let newly_reserved: Vec<i64> = maps
            .opener_by_tab
            .iter()
            .filter(|(tab, opener)| {
                !maps.host_reserved.contains(tab) && maps.host_reserved.contains(opener)
            })
            .map(|(tab, _)| *tab)
            .collect();
        if newly_reserved.is_empty() {
            return;
        }
        maps.host_reserved.extend(newly_reserved);
    }
}

fn prune_recently_destroyed(maps: &mut TargetMaps, now: Instant) {
    maps.recently_destroyed.retain(|_, entry| {
        now.duration_since(entry.destroyed_at) < Duration::from_millis(GRACE_MS)
    });
    maps.recently_destroyed_reserved
        .retain(|_, &mut destroyed_at| {
            now.duration_since(destroyed_at) < Duration::from_millis(GRACE_MS)
        });
}

#[cfg(test)]
mod tests {
    use super::{TabIdentity, TabRegistry};
    use crate::{ids::ConvoId, services::sessions::PageOwnership};
    use browseros_cdp::{CdpError, CdpEvent, SessionId, TargetedEvents};
    use browseros_core::{BrowserSession, BrowserSessionHooks, CdpConnection, PageId, TabId};
    use futures_util::future::BoxFuture;
    use serde_json::{Value, json};
    use std::{
        sync::{
            Arc, Mutex as StdMutex,
            atomic::{AtomicUsize, Ordering},
        },
        time::Duration,
    };
    use tokio::sync::{broadcast, mpsc};

    struct TabListConnection {
        events: broadcast::Sender<Arc<CdpEvent>>,
        targeted: TargetedEvents,
        list_calls: AtomicUsize,
        list_params: StdMutex<Vec<Value>>,
        extra_tabs: StdMutex<Vec<Value>>,
    }

    impl TabListConnection {
        fn new() -> Arc<Self> {
            let (events, _) = broadcast::channel(8);
            Arc::new(Self {
                events,
                targeted: TargetedEvents::default(),
                list_calls: AtomicUsize::new(0),
                list_params: StdMutex::new(Vec::new()),
                extra_tabs: StdMutex::new(Vec::new()),
            })
        }

        /// Lists another tab after the fixture's first one, as a tab a page just opened.
        fn add_tab(&self, tab_id: i64, target_id: &str) {
            self.extra_tabs
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(json!({
                    "tabId": tab_id,
                    "targetId": target_id,
                    "url": "https://example.com/opened",
                    "title": "Opened",
                    "isActive": false,
                    "isLoading": false,
                    "loadProgress": 1.0,
                    "isPinned": false,
                    "isHidden": false,
                    "windowId": 1,
                    "index": 1
                }));
        }

        /// Offers `event` to its method's targeted subscribers and broadcasts it only when none
        /// took it, as `CdpClient` does. Fails when the broadcast is needed and no one reads it.
        fn emit(&self, event: CdpEvent) -> Result<(), broadcast::error::SendError<Arc<CdpEvent>>> {
            if let Some(event) = self.targeted.deliver(event) {
                self.events.send(Arc::new(event))?;
            }
            Ok(())
        }

        fn list_params(&self) -> Vec<Value> {
            self.list_params
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        }
    }

    impl CdpConnection for TabListConnection {
        fn send<'a>(
            &'a self,
            method: &'a str,
            params: Value,
            session: Option<&'a browseros_core::SessionId>,
        ) -> futures_util::future::BoxFuture<'a, Result<Value, browseros_cdp::CdpError>> {
            self.send_at_epoch(1, method, params, session)
        }

        fn send_at_epoch<'a>(
            &'a self,
            expected_epoch: u64,
            method: &'a str,
            params: Value,
            _session: Option<&'a SessionId>,
        ) -> BoxFuture<'a, Result<Value, CdpError>> {
            Box::pin(async move {
                // This fixture's epoch is immutable; validation and any synchronous
                // recorded publication cannot be separated by a reconnect.
                if expected_epoch != 1 {
                    return Err(browseros_cdp::CdpError::ConnectionEpochChanged {
                        expected: expected_epoch,
                        actual: 1,
                    });
                }
                match method {
                    "Browser.getTabs" => {
                        self.list_calls.fetch_add(1, Ordering::SeqCst);
                        self.list_params
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .push(params);
                        let mut tabs = vec![json!({
                            "tabId": 11,
                            "targetId": "target-a",
                            "url": "https://example.com",
                            "title": "Example",
                            "isActive": true,
                            "isLoading": false,
                            "loadProgress": 1.0,
                            "isPinned": false,
                            "isHidden": false,
                            "windowId": 1,
                            "index": 0
                        })];
                        tabs.extend(
                            self.extra_tabs
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .iter()
                                .cloned(),
                        );
                        Ok(json!({ "tabs": tabs }))
                    }
                    _ => Ok(json!({})),
                }
            })
        }

        fn send_raw_json<'a>(
            &'a self,
            _method: &'a str,
            _params_json: &'a str,
            _session: Option<&'a SessionId>,
        ) -> BoxFuture<'a, Result<String, CdpError>> {
            Box::pin(async { Ok("{}".to_string()) })
        }

        fn send_raw_json_at_epoch<'a>(
            &'a self,
            expected_epoch: u64,
            method: &'a str,
            params_json: &'a str,
            session: Option<&'a browseros_core::SessionId>,
        ) -> futures_util::future::BoxFuture<'a, Result<String, browseros_cdp::CdpError>> {
            Box::pin(async move {
                let params = serde_json::from_str(params_json).map_err(|error| {
                    browseros_cdp::CdpError::Protocol {
                        code: -1,
                        message: error.to_string(),
                    }
                })?;
                Ok(self
                    .send_at_epoch(expected_epoch, method, params, session)
                    .await?
                    .to_string())
            })
        }

        fn events(&self) -> broadcast::Receiver<Arc<CdpEvent>> {
            self.events.subscribe()
        }

        fn events_targeted(&self, method: &str) -> mpsc::UnboundedReceiver<CdpEvent> {
            self.targeted.subscribe(method)
        }

        fn is_connected(&self) -> bool {
            true
        }

        fn connection_epoch(&self) -> u64 {
            1
        }
    }

    fn map_with_releases(releases: Arc<tokio::sync::Mutex<Vec<String>>>) -> Arc<TabRegistry> {
        TabRegistry::new_with_releaser(Arc::new(move |target_id| {
            let releases = releases.clone();
            Box::pin(async move {
                releases.lock().await.push(target_id);
                Ok(())
            }) as BoxFuture<'static, crate::error::AppResult<()>>
        }))
    }

    #[tokio::test]
    async fn rebuilds_and_maintains_both_lookup_directions() {
        let map = map_with_releases(Arc::default());
        map.rebuild_from_tabs(
            1,
            vec![
                TabIdentity::new(11, "target-a"),
                TabIdentity::new(22, "target-b"),
            ],
        )
        .await;

        assert_eq!(
            map.target_for_tab_cached(11).await.as_deref(),
            Some("target-a")
        );
        assert_eq!(map.tab_for_target("target-b").await, Some(22));
    }

    #[tokio::test]
    async fn resolves_a_miss_once_and_caches_it() {
        let map = map_with_releases(Arc::default());
        let calls = AtomicUsize::new(0);

        let first = map
            .resolve_with(33, |_| async {
                calls.fetch_add(1, Ordering::SeqCst);
                Some(TabIdentity::new(33, "target-c"))
            })
            .await;
        let second = map
            .resolve_with(33, |_| async {
                calls.fetch_add(1, Ordering::SeqCst);
                None
            })
            .await;

        assert_eq!(first.as_deref(), Some("target-c"));
        assert_eq!(second.as_deref(), Some("target-c"));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    /// Seeding alone cannot adopt a new epoch, which is why the link monitor must
    /// attach on a transition rather than only retrying the seed.
    ///
    /// The rebuild refuses an epoch that differs from the one it holds, so a
    /// seed-only call after a reconnect is a silent no-op: readiness never arrives,
    /// the retry spins, and the listener stays bound to the previous epoch. This is
    /// the half that a seed-only retry path got wrong.
    #[tokio::test]
    async fn seeding_alone_cannot_adopt_a_new_epoch() -> anyhow::Result<()> {
        let connection = TabListConnection::new();
        let session = BrowserSession::new(connection.clone(), BrowserSessionHooks::default());
        let map = map_with_releases(Arc::default());

        map.observe_session(session.clone(), 1).await?;
        assert!(map.is_ready(1));

        // What a reconnect looks like if only the seeding half is called.
        map.reseed(&session, 2).await?;

        assert!(
            !map.is_ready(2),
            "seeding alone must not be mistaken for adopting the new epoch"
        );
        // And the attach does adopt it, which is the fix.
        map.observe_session(session.clone(), 2).await?;
        assert!(map.is_ready(2));
        Ok(())
    }

    /// A socket reconnect inside one client bumps the epoch, and the listener is
    /// bound to an epoch, so it exits. Something has to subscribe again or tab
    /// events stop being processed: popups lose opener inheritance and closed tabs
    /// are never cleaned up. The attach is what subscribes, and it happens per
    /// client, not per socket, so the link monitor has to call it on every epoch.
    #[tokio::test]
    async fn an_epoch_change_gets_a_listener_that_still_processes_events() -> anyhow::Result<()> {
        let connection = TabListConnection::new();
        let session = BrowserSession::new(connection.clone(), BrowserSessionHooks::default());
        let map = map_with_releases(Arc::default());

        map.observe_session(session.clone(), 1).await?;
        // The reconnect: same client and session, a new epoch.
        map.observe_session(session.clone(), 2).await?;

        let sent = connection.emit(CdpEvent {
            method: "Target.targetInfoChanged".to_string(),
            params: json!({"targetInfo": {"targetId": "target-after-reconnect", "type": "page", "tabId": 77}}),
            session_id: None,
        });
        assert!(
            sent.is_ok(),
            "a listener must be subscribed to receive this"
        );

        let mut mapped = None;
        for _ in 0..50 {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            mapped = map.target_for_tab_cached(77).await;
            if mapped.is_some() {
                break;
            }
        }

        assert_eq!(
            mapped.as_deref(),
            Some("target-after-reconnect"),
            "the new epoch must have a listener processing events"
        );
        Ok(())
    }

    #[tokio::test]
    async fn target_events_upsert_only_page_targets_with_tab_ids() {
        let map = map_with_releases(Arc::default());
        map.rebuild_from_tabs(1, Vec::new()).await;
        map.handle_event(
            1,
            &CdpEvent {
                method: "Target.targetCreated".to_string(),
                params: json!({"targetInfo": {"targetId": "target-d", "type": "page"}}),
                session_id: None,
            },
        )
        .await;
        assert_eq!(map.tab_for_target("target-d").await, None);

        map.handle_event(
            1,
            &CdpEvent {
                method: "Target.targetInfoChanged".to_string(),
                params: json!({"targetInfo": {"targetId": "target-d", "type": "page", "tabId": 44}}),
                session_id: None,
            },
        )
        .await;

        assert_eq!(
            map.target_for_tab_cached(44).await.as_deref(),
            Some("target-d")
        );
    }

    #[tokio::test]
    async fn target_created_inherits_the_live_opener_tab_owner() {
        let inherited = Arc::new(tokio::sync::Mutex::new(Vec::new()));
        let captured = inherited.clone();
        let map = TabRegistry::new_with_callbacks(
            Arc::new(|_| Box::pin(async { Ok(()) })),
            Arc::new(move |_, openers: Vec<i64>, tab_id, target_id| {
                let captured = captured.clone();
                Box::pin(async move {
                    captured.lock().await.push((openers[0], tab_id, target_id));
                    Ok(())
                })
            }),
        );
        map.rebuild_from_tabs(1, vec![TabIdentity::new(11, "target-opener")])
            .await;
        map.handle_event(
            1,
            &CdpEvent {
                method: "Target.targetCreated".to_string(),
                params: json!({
                    "targetInfo": {
                        "targetId": "target-popup",
                        "type": "page",
                        "tabId": 22,
                        "openerId": "target-opener"
                    }
                }),
                session_id: None,
            },
        )
        .await;
        for _ in 0..100 {
            if !inherited.lock().await.is_empty() {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert_eq!(
            *inherited.lock().await,
            vec![(11, 22, "target-popup".to_string())]
        );
    }

    async fn observed_registry() -> anyhow::Result<(
        Arc<TabListConnection>,
        Arc<BrowserSession>,
        Arc<PageOwnership>,
        tempfile::TempDir,
    )> {
        let root = tempfile::tempdir()?;
        let database =
            crate::db::Database::open(root.path().join(crate::db::DATABASE_FILENAME)).await?;
        let ledger = Arc::new(crate::db::SessionTabLedger::new(database));
        let ownership = Arc::new(PageOwnership::new());
        let connection = TabListConnection::new();
        let session = BrowserSession::new(connection.clone(), BrowserSessionHooks::default());
        TabRegistry::new(ledger, ownership.clone())
            .observe_session(session.clone(), 1)
            .await?;
        Ok((connection, session, ownership, root))
    }

    async fn page_for_tab(session: &BrowserSession, tab_id: i64) -> anyhow::Result<PageId> {
        session
            .pages
            .resolve_tab_ids(&[TabId(tab_id)])
            .await?
            .remove(&TabId(tab_id))
            .ok_or_else(|| anyhow::anyhow!("tab {tab_id} is not listed"))
    }

    fn opened_from(connection: &TabListConnection, opener_target: &str) -> anyhow::Result<()> {
        connection.add_tab(22, "target-opened");
        connection
            .emit(CdpEvent {
                method: "Target.targetCreated".to_string(),
                params: json!({
                    "targetInfo": {
                        "targetId": "target-opened",
                        "type": "page",
                        "tabId": 22,
                        "openerId": opener_target
                    }
                }),
                session_id: None,
            })
            .map_err(|error| anyhow::anyhow!("no listener for target events: {error}"))
    }

    /// A link with target=_blank or a window.open() in an agent's tab opens a tab the
    /// agent caused, so `tabs` must list it as that agent's and not as the user's.
    #[tokio::test]
    async fn a_tab_opened_by_an_agent_page_belongs_to_that_agent() -> anyhow::Result<()> {
        let (connection, session, ownership, _root) = observed_registry().await?;
        let agent = ConvoId::new("agent");
        ownership
            .claim_page(agent.clone(), page_for_tab(&session, 11).await?)
            .await;

        opened_from(&connection, "target-a")?;

        let opened = page_for_tab(&session, 22).await?;
        let owner = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Some(owner) = ownership.owner_of_page(&opened).await {
                    break owner;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .map_err(|_| anyhow::anyhow!("the opened tab never joined its opener's owner"))?;
        assert_eq!(owner, agent);
        Ok(())
    }

    #[tokio::test]
    async fn a_tab_opened_by_a_user_page_stays_the_users() -> anyhow::Result<()> {
        let (connection, session, ownership, _root) = observed_registry().await?;

        opened_from(&connection, "target-a")?;

        let opened = page_for_tab(&session, 22).await?;
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(ownership.owner_of_page(&opened).await, None);
        Ok(())
    }

    fn emit_opened(
        connection: &TabListConnection,
        tab_id: i64,
        target: &str,
        opener_target: &str,
    ) -> anyhow::Result<()> {
        connection
            .emit(CdpEvent {
                method: "Target.targetCreated".to_string(),
                params: json!({
                    "targetInfo": {
                        "targetId": target,
                        "type": "page",
                        "tabId": tab_id,
                        "openerId": opener_target
                    }
                }),
                session_id: None,
            })
            .map_err(|error| anyhow::anyhow!("no listener for target events: {error}"))
    }

    async fn owner_within(
        ownership: &PageOwnership,
        page: &PageId,
        wait: Duration,
    ) -> Option<ConvoId> {
        tokio::time::timeout(wait, async {
            loop {
                if let Some(owner) = ownership.owner_of_page(page).await {
                    break owner;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .ok()
    }

    /// Agent tab A opens B, and B opens C before B is listed or claimed. C still belongs to
    /// the agent, because its opener chain leads back to the agent's tab.
    #[tokio::test]
    async fn a_tab_opened_by_a_popup_not_yet_claimed_belongs_to_the_agent() -> anyhow::Result<()> {
        let (connection, session, ownership, _root) = observed_registry().await?;
        let agent = ConvoId::new("agent");
        ownership
            .claim_page(agent.clone(), page_for_tab(&session, 11).await?)
            .await;

        emit_opened(&connection, 22, "target-b", "target-a")?;
        connection.add_tab(33, "target-c");
        emit_opened(&connection, 33, "target-c", "target-b")?;

        let popup_of_popup = page_for_tab(&session, 33).await?;
        assert_eq!(
            owner_within(&ownership, &popup_of_popup, Duration::from_secs(2)).await,
            Some(agent.clone())
        );
        connection.add_tab(22, "target-b");
        let popup = page_for_tab(&session, 22).await?;
        assert_eq!(
            owner_within(&ownership, &popup, Duration::from_secs(2)).await,
            Some(agent)
        );
        Ok(())
    }

    #[tokio::test]
    async fn tabs_a_user_page_opens_in_a_chain_stay_the_users() -> anyhow::Result<()> {
        let (connection, session, ownership, _root) = observed_registry().await?;

        connection.add_tab(22, "target-b");
        emit_opened(&connection, 22, "target-b", "target-a")?;
        connection.add_tab(33, "target-c");
        emit_opened(&connection, 33, "target-c", "target-b")?;

        let popup = page_for_tab(&session, 22).await?;
        let popup_of_popup = page_for_tab(&session, 33).await?;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(ownership.owner_of_page(&popup).await, None);
        assert_eq!(ownership.owner_of_page(&popup_of_popup).await, None);
        Ok(())
    }

    #[tokio::test]
    async fn target_destroyed_removes_the_mapping_and_releases_claims() {
        let releases: Arc<tokio::sync::Mutex<Vec<String>>> = Arc::default();
        let map = map_with_releases(releases.clone());
        map.rebuild_from_tabs(1, vec![TabIdentity::new(55, "target-e")])
            .await;

        map.handle_event(
            1,
            &CdpEvent {
                method: "Target.targetDestroyed".to_string(),
                params: json!({"targetId": "target-e"}),
                session_id: None,
            },
        )
        .await;
        tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                if !releases.lock().await.is_empty() {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap_or_else(|error| panic!("claim release timed out: {error}"));

        assert_eq!(map.tab_for_target("target-e").await, None);
        assert_eq!(*releases.lock().await, vec!["target-e"]);
    }

    #[tokio::test(start_paused = true)]
    async fn resolves_a_recently_destroyed_tab_until_the_grace_expires() {
        let map = map_with_releases(Arc::default());
        map.rebuild_from_tabs(1, vec![TabIdentity::new(55, "target-e")])
            .await;
        map.remove("target-e").await;
        let calls = AtomicUsize::new(0);

        let during_grace = map
            .resolve_with(55, |_| async {
                calls.fetch_add(1, Ordering::SeqCst);
                None
            })
            .await;
        tokio::time::advance(Duration::from_millis(super::GRACE_MS)).await;
        let after_grace = map
            .resolve_with(55, |_| async {
                calls.fetch_add(1, Ordering::SeqCst);
                None
            })
            .await;

        assert_eq!(during_grace.as_deref(), Some("target-e"));
        assert_eq!(after_grace, None);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    /// The link monitor retries seeding every second while the map is incomplete,
    /// so the retry has to be free once the map is ready, and must not go through
    /// `observe_session`: that subscribes an event listener which lives until the
    /// epoch changes, so one attempt per second would leave one listener per second.
    #[tokio::test]
    async fn reseed_repeats_for_free_and_leaves_the_epoch_alone() -> anyhow::Result<()> {
        let connection = TabListConnection::new();
        let session = BrowserSession::new(connection.clone(), BrowserSessionHooks::default());
        let map = map_with_releases(Arc::default());

        // The attach happens once, on the link transition, and owns the listener.
        map.observe_session(session.clone(), 1).await?;
        assert!(map.is_ready(1));
        assert_eq!(connection.list_calls.load(Ordering::SeqCst), 1);

        // Then the timer retries through the seeding half alone.
        for _ in 0..5 {
            map.reseed(&session, 1).await?;
        }

        assert!(map.is_ready(1));
        assert_eq!(
            connection.list_calls.load(Ordering::SeqCst),
            1,
            "a ready epoch must cost nothing to retry, because this runs on a timer"
        );
        Ok(())
    }

    #[tokio::test]
    async fn forced_rebuild_refreshes_an_already_ready_epoch() -> anyhow::Result<()> {
        let connection = TabListConnection::new();
        let session = BrowserSession::new(connection.clone(), BrowserSessionHooks::default());
        let map = map_with_releases(Arc::default());
        map.observe_session(session.clone(), 1).await?;
        assert!(map.is_ready(1));
        assert_eq!(connection.list_calls.load(Ordering::SeqCst), 1);

        map.rebuild_from_session(&session, 1, false).await?;
        assert_eq!(connection.list_calls.load(Ordering::SeqCst), 1);
        map.rebuild_from_session(&session, 1, true).await?;
        assert_eq!(connection.list_calls.load(Ordering::SeqCst), 2);
        assert_eq!(connection.list_params(), vec![json!({}), json!({})]);
        Ok(())
    }

    #[test]
    fn an_emitted_event_reaches_its_targeted_subscriber_and_not_the_broadcast() -> anyhow::Result<()>
    {
        let connection = TabListConnection::new();
        let mut broadcast = connection.events();
        let mut targeted = connection.events_targeted("Runtime.bindingCalled");
        connection.emit(CdpEvent {
            method: "Runtime.bindingCalled".to_string(),
            params: json!({ "name": "probe" }),
            session_id: None,
        })?;
        assert_eq!(targeted.try_recv()?.params["name"], "probe");
        assert!(
            broadcast.try_recv().is_err(),
            "a method with a live targeted subscriber must bypass the broadcast"
        );
        Ok(())
    }
}
