use browseros_core::{BrowserSession, PageId, TargetId, pages::PageInfo};
use std::{
    cmp::Reverse,
    collections::{HashMap, VecDeque},
    future::Future,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicI64, AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::Mutex;

/// Tabs and sessions stay active through an ordinary pause between calls.
pub(super) const ACTIVE_WINDOW: Duration = Duration::from_secs(60);
const RECENT_TOOLS_CAP: usize = 8;
const USE_SYSTEM_TIME: i64 = i64::MIN;
/// Total activity records retained across tabs (`CLAW_TAB_ACTIVITY_CAP`; `0` disables the cap).
const DEFAULT_RECORD_CAP: usize = 4_096;
/// How long an activity record whose page cannot be refreshed is retained before pruning
/// (`CLAW_TAB_ACTIVITY_TTL_MS`; default 10 minutes; `0` disables pruning).
const DEFAULT_UNAVAILABLE_TTL_MS: i64 = 10 * 60 * 1_000;

fn configured_record_cap() -> usize {
    static VALUE: OnceLock<usize> = OnceLock::new();
    *VALUE.get_or_init(|| {
        std::env::var("CLAW_TAB_ACTIVITY_CAP")
            .ok()
            .and_then(|raw| raw.trim().parse::<usize>().ok())
            .unwrap_or(DEFAULT_RECORD_CAP)
    })
}

fn configured_unavailable_ttl_ms() -> i64 {
    static VALUE: OnceLock<i64> = OnceLock::new();
    *VALUE.get_or_init(|| {
        std::env::var("CLAW_TAB_ACTIVITY_TTL_MS")
            .ok()
            .and_then(|raw| raw.trim().parse::<i64>().ok())
            .filter(|value| *value >= 0)
            .unwrap_or(DEFAULT_UNAVAILABLE_TTL_MS)
    })
}

#[derive(Debug, Clone)]
pub struct ToolEvent {
    pub name: String,
    /// Unix-epoch milliseconds.
    pub at: i64,
}

#[derive(Debug, Clone)]
pub struct TabActivityRecord {
    pub target_id: String,
    /// Browser tab id joining recorder batches to CDP-side state.
    pub tab_id: i64,
    pub page_id: u32,
    pub url: String,
    pub title: String,
    /// MCP session currently claiming the tab; recording ingest rejects stale claims.
    pub session_id: String,
    pub agent_id: String,
    pub slug: String,
    /// Unix-epoch milliseconds.
    pub first_tool_at: i64,
    /// Unix-epoch milliseconds.
    pub last_tool_at: i64,
    pub last_tool_name: String,
    pub tool_count: usize,
    pub recent_tools: Vec<ToolEvent>,
    pub status: &'static str,
}

#[derive(Debug, Clone)]
struct RawRecord {
    /// Replaced on every mutation so reconciliation can detect both updates and remove/reinsert ABA races.
    version: Arc<()>,
    target_id: String,
    tab_id: i64,
    page_id: u32,
    session_id: String,
    agent_id: String,
    slug: String,
    first_tool_at: i64,
    last_tool_at: i64,
    last_tool_name: String,
    tool_count: usize,
    recent_tools: VecDeque<ToolEvent>,
}

impl RawRecord {
    fn new(target_id: String, input: RecordToolInput, now: i64) -> Self {
        let mut recent_tools = VecDeque::new();
        recent_tools.push_back(ToolEvent {
            name: input.tool_name.clone(),
            at: now,
        });
        Self {
            version: Arc::new(()),
            target_id,
            tab_id: input.tab_id,
            page_id: input.page_id,
            session_id: input.session_id,
            agent_id: input.agent_id,
            slug: input.slug,
            first_tool_at: now,
            last_tool_at: now,
            last_tool_name: input.tool_name,
            tool_count: 1,
            recent_tools,
        }
    }
}

enum LivePageState {
    Live {
        target_id: String,
        tab_id: i64,
        url: String,
        title: String,
    },
    Missing,
    Unavailable,
}

#[derive(Clone)]
pub struct TabActivityService {
    records: Arc<Mutex<HashMap<String, RawRecord>>>,
    now_override_ms: Arc<AtomicI64>,
    max_records: usize,
    unavailable_ttl_ms: i64,
    pruned_total: Arc<AtomicU64>,
}

impl Default for TabActivityService {
    fn default() -> Self {
        Self {
            records: Arc::new(Mutex::new(HashMap::new())),
            now_override_ms: Arc::new(AtomicI64::new(USE_SYSTEM_TIME)),
            max_records: configured_record_cap(),
            unavailable_ttl_ms: configured_unavailable_ttl_ms(),
            pruned_total: Arc::new(AtomicU64::new(0)),
        }
    }
}

pub struct RecordToolInput {
    pub target_id: TargetId,
    pub tab_id: i64,
    pub page_id: u32,
    pub session_id: String,
    pub agent_id: String,
    pub slug: String,
    pub tool_name: String,
}

impl TabActivityService {
    pub async fn record_tool(&self, input: RecordToolInput) {
        let now = self.now_ms();
        let target_key = input.target_id.as_str().to_string();
        let mut records = self.records.lock().await;
        if let Some(existing) = records.get_mut(&target_key)
            && existing.session_id == input.session_id
        {
            existing.version = Arc::new(());
            existing.tab_id = input.tab_id;
            existing.page_id = input.page_id;
            existing.agent_id = input.agent_id;
            existing.slug = input.slug;
            existing.last_tool_at = now;
            existing.last_tool_name = input.tool_name.clone();
            existing.tool_count += 1;
            existing.recent_tools.push_back(ToolEvent {
                name: input.tool_name,
                at: now,
            });
            while existing.recent_tools.len() > RECENT_TOOLS_CAP {
                existing.recent_tools.pop_front();
            }
            return;
        }
        if !records.contains_key(&target_key) {
            while self.max_records > 0 && records.len() >= self.max_records {
                let Some(oldest) = records
                    .iter()
                    .min_by_key(|(key, record)| (record.last_tool_at, key.clone()))
                    .map(|(key, _)| key.clone())
                else {
                    break;
                };
                records.remove(&oldest);
                self.pruned_total.fetch_add(1, Ordering::Relaxed);
            }
        }
        records.insert(target_key.clone(), RawRecord::new(target_key, input, now));
    }

    /// Number of activity records currently retained (for tests and memory gauges).
    #[doc(hidden)]
    pub async fn retained_records(&self) -> usize {
        self.records.lock().await.len()
    }

    /// Records dropped by the count cap or the unavailable-page TTL.
    #[doc(hidden)]
    pub fn pruned_total(&self) -> u64 {
        self.pruned_total.load(Ordering::Relaxed)
    }

    /// Overrides the record cap and unavailable TTL (milliseconds) for tests.
    #[doc(hidden)]
    #[must_use]
    pub fn with_limits(mut self, max_records: usize, unavailable_ttl_ms: i64) -> Self {
        self.max_records = max_records;
        self.unavailable_ttl_ms = unavailable_ttl_ms;
        self
    }

    /// Reconciles stored trails against live page and target identity before exposing them.
    pub async fn snapshot(&self, session: Option<&BrowserSession>) -> Vec<TabActivityRecord> {
        let Some(session) = session else {
            return Vec::new();
        };
        if !session.is_connected() {
            return Vec::new();
        }
        self.snapshot_with(|page_id| async move {
            if !session.is_connected() {
                return LivePageState::Unavailable;
            }
            match session.pages.refresh(page_id).await {
                Ok(Some(info)) => LivePageState::Live {
                    target_id: info.target_id.into_inner(),
                    tab_id: info.tab_id.0,
                    url: info.url,
                    title: info.title,
                },
                Ok(None) => LivePageState::Missing,
                Err(_) => LivePageState::Unavailable,
            }
        })
        .await
    }

    /// Reconciles activity against one authoritative browser-page snapshot.
    pub async fn reconcile_pages(&self, pages: &[PageInfo]) -> Vec<TabActivityRecord> {
        let pages = pages
            .iter()
            .map(|page| (page.page_id.0, page.clone()))
            .collect::<HashMap<_, _>>();
        self.snapshot_with(|page_id| {
            let page = pages.get(&page_id.0).cloned();
            async move {
                match page {
                    Some(page) => LivePageState::Live {
                        target_id: page.target_id.into_inner(),
                        tab_id: page.tab_id.0,
                        url: page.url,
                        title: page.title,
                    },
                    None => LivePageState::Missing,
                }
            }
        })
        .await
    }

    async fn snapshot_with<F, Fut>(&self, resolve: F) -> Vec<TabActivityRecord>
    where
        F: Fn(PageId) -> Fut,
        Fut: Future<Output = LivePageState>,
    {
        let now = self.now_ms();
        let target_ids = self
            .records
            .lock()
            .await
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        let mut rows = Vec::with_capacity(target_ids.len());
        for target_id in target_ids {
            loop {
                let candidate = {
                    let records = self.records.lock().await;
                    records.get(&target_id).cloned()
                };
                let Some(candidate) = candidate else {
                    break;
                };
                let live = resolve(PageId(candidate.page_id)).await;
                let mut records = self.records.lock().await;
                let Some(current) = records.get(&target_id) else {
                    break;
                };
                if !Arc::ptr_eq(&current.version, &candidate.version) {
                    drop(records);
                    continue;
                }
                match live {
                    LivePageState::Live {
                        target_id: live_target_id,
                        tab_id: live_tab_id,
                        url,
                        title,
                    } if live_target_id == candidate.target_id
                        && live_tab_id == candidate.tab_id =>
                    {
                        rows.push(TabActivityRecord {
                            target_id: candidate.target_id,
                            tab_id: candidate.tab_id,
                            page_id: candidate.page_id,
                            url,
                            title,
                            session_id: candidate.session_id,
                            agent_id: candidate.agent_id,
                            slug: candidate.slug,
                            first_tool_at: candidate.first_tool_at,
                            last_tool_at: candidate.last_tool_at,
                            last_tool_name: candidate.last_tool_name,
                            tool_count: candidate.tool_count,
                            recent_tools: candidate.recent_tools.into_iter().collect(),
                            status: if now.saturating_sub(candidate.last_tool_at)
                                < i64::try_from(ACTIVE_WINDOW.as_millis()).unwrap_or(60_000)
                            {
                                "active"
                            } else {
                                "idle"
                            },
                        });
                    }
                    LivePageState::Live { .. } | LivePageState::Missing => {
                        records.remove(&target_id);
                    }
                    // An unavailable browser refresh is not confirmed page death; retain the record
                    // so its activity can recover after reconnect, but only until its TTL.
                    LivePageState::Unavailable => {
                        if self.unavailable_ttl_ms > 0
                            && now.saturating_sub(candidate.last_tool_at) > self.unavailable_ttl_ms
                        {
                            records.remove(&target_id);
                            self.pruned_total.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
                break;
            }
        }
        rows.sort_by_key(|row| Reverse(row.last_tool_at));
        rows
    }

    fn now_ms(&self) -> i64 {
        let override_ms = self.now_override_ms.load(Ordering::Relaxed);
        if override_ms == USE_SYSTEM_TIME {
            now_ms()
        } else {
            override_ms
        }
    }

    #[doc(hidden)]
    pub fn set_now_for_testing(&self, now_ms: i64) {
        self.now_override_ms.store(now_ms, Ordering::Relaxed);
    }
}

fn now_ms() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(duration) => i64::try_from(duration.as_millis()).unwrap_or(i64::MAX),
        Err(_) => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::{LivePageState, RecordToolInput, TabActivityService};
    use browseros_cdp::{CdpError, CdpEvent, TargetedEvents};
    use browseros_core::{
        BrowserSession, BrowserSessionHooks, CdpConnection, PageId, SessionId as ProtocolSessionId,
        TargetId,
    };
    use futures_util::future::BoxFuture;
    use serde_json::Value;
    use std::{
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        time::Duration,
    };
    use tokio::sync::{Notify, broadcast, mpsc};

    struct DisconnectedConnection {
        events: broadcast::Sender<Arc<CdpEvent>>,
        targeted: TargetedEvents,
    }

    impl DisconnectedConnection {
        fn new() -> Arc<Self> {
            let (events, _) = broadcast::channel(1);
            Arc::new(Self {
                events,
                targeted: TargetedEvents::default(),
            })
        }
    }

    impl CdpConnection for DisconnectedConnection {
        fn send<'a>(
            &'a self,
            method: &'a str,
            params: Value,
            session: Option<&'a browseros_core::SessionId>,
        ) -> futures_util::future::BoxFuture<'a, Result<Value, browseros_cdp::CdpError>> {
            self.send_at_epoch(0, method, params, session)
        }

        fn send_at_epoch<'a>(
            &'a self,
            expected_epoch: u64,
            _method: &'a str,
            _params: Value,
            _session: Option<&'a ProtocolSessionId>,
        ) -> BoxFuture<'a, Result<Value, CdpError>> {
            Box::pin(async move {
                // This fixture's epoch is immutable; validation and any synchronous
                // recorded publication cannot be separated by a reconnect.
                if expected_epoch != 0 {
                    return Err(browseros_cdp::CdpError::ConnectionEpochChanged {
                        expected: expected_epoch,
                        actual: 0,
                    });
                }
                Err(CdpError::NotConnected)
            })
        }

        fn send_raw_json<'a>(
            &'a self,
            _method: &'a str,
            _params_json: &'a str,
            _session: Option<&'a ProtocolSessionId>,
        ) -> BoxFuture<'a, Result<String, CdpError>> {
            Box::pin(async { Err(CdpError::NotConnected) })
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
            false
        }

        fn connection_epoch(&self) -> u64 {
            0
        }
    }

    struct RebindingConnection {
        events: broadcast::Sender<Arc<CdpEvent>>,
        targeted: TargetedEvents,
        list_calls: AtomicUsize,
        refresh_started: Notify,
        release_refresh: Notify,
    }

    impl RebindingConnection {
        fn new() -> Arc<Self> {
            let (events, _) = broadcast::channel(1);
            Arc::new(Self {
                events,
                targeted: TargetedEvents::default(),
                list_calls: AtomicUsize::new(0),
                refresh_started: Notify::new(),
                release_refresh: Notify::new(),
            })
        }

        fn tab(target_id: &str) -> Value {
            serde_json::json!({
                "tabId": 101,
                "targetId": target_id,
                "url": format!("https://example.com/{target_id}"),
                "title": target_id,
                "isActive": true,
                "isLoading": false,
                "loadProgress": 1.0,
                "isPinned": false,
                "isHidden": false,
                "windowId": 1,
                "index": 0
            })
        }
    }

    impl CdpConnection for RebindingConnection {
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
            _params: Value,
            _session: Option<&'a ProtocolSessionId>,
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
                        let target_id = if self.list_calls.fetch_add(1, Ordering::SeqCst) == 0 {
                            "target-old"
                        } else {
                            "target-new"
                        };
                        Ok(serde_json::json!({ "tabs": [Self::tab(target_id)] }))
                    }
                    "Browser.getTabInfo" => {
                        self.refresh_started.notify_one();
                        self.release_refresh.notified().await;
                        Ok(serde_json::json!({ "tab": Self::tab("target-old") }))
                    }
                    _ => Ok(serde_json::json!({})),
                }
            })
        }

        fn send_raw_json<'a>(
            &'a self,
            _method: &'a str,
            _params_json: &'a str,
            _session: Option<&'a ProtocolSessionId>,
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

    async fn record(
        service: &TabActivityService,
        target_id: &str,
        page_id: u32,
        session_id: &str,
        tool_name: &str,
    ) {
        service
            .record_tool(RecordToolInput {
                target_id: TargetId::from(target_id.to_string()),
                tab_id: i64::from(page_id) + 100,
                page_id,
                session_id: session_id.to_string(),
                agent_id: session_id.to_string(),
                slug: "codex".to_string(),
                tool_name: tool_name.to_string(),
            })
            .await;
    }

    fn live(target_id: &str, tab_id: i64, url: &str, title: &str) -> LivePageState {
        LivePageState::Live {
            target_id: target_id.to_string(),
            tab_id,
            url: url.to_string(),
            title: title.to_string(),
        }
    }

    #[tokio::test]
    async fn latest_session_and_tab_replace_the_target_association() {
        let service = TabActivityService::default();
        service.set_now_for_testing(100);
        for (session_id, tab_id, tool_name) in [
            ("session-1", 101, "navigate"),
            ("session-2", 202, "snapshot"),
        ] {
            service
                .record_tool(RecordToolInput {
                    target_id: TargetId::from("target-1".to_string()),
                    tab_id,
                    page_id: 7,
                    session_id: session_id.to_string(),
                    agent_id: session_id.to_string(),
                    slug: "codex".to_string(),
                    tool_name: tool_name.to_string(),
                })
                .await;
            service.set_now_for_testing(200);
        }

        let records = service
            .snapshot_with(|_| async {
                live("target-1", 202, "https://example.com/current", "Current")
            })
            .await;
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].session_id, "session-2");
        assert_eq!(records[0].tab_id, 202);
        assert_eq!(records[0].first_tool_at, 200);
        assert_eq!(records[0].last_tool_at, 200);
        assert_eq!(records[0].last_tool_name, "snapshot");
        assert_eq!(records[0].tool_count, 1);
        assert_eq!(records[0].recent_tools.len(), 1);
        assert_eq!(records[0].recent_tools[0].name, "snapshot");
        assert_eq!(records[0].url, "https://example.com/current");
        assert_eq!(records[0].title, "Current");
    }

    #[tokio::test]
    async fn a_pause_between_tool_calls_still_reads_as_active() {
        let service = TabActivityService::default();
        service.set_now_for_testing(1_000);
        record(&service, "target-1", 1, "session-1", "navigate").await;

        for (now, expected) in [
            (1_000 + 45_000, "active"),
            (1_000 + 59_999, "active"),
            (1_000 + 60_000, "idle"),
        ] {
            service.set_now_for_testing(now);
            let records = service
                .snapshot_with(|_| async {
                    live("target-1", 101, "https://example.com/current", "Current")
                })
                .await;
            assert_eq!(
                records[0].status,
                expected,
                "{}s after the last tool call",
                (now - 1_000) / 1_000
            );
        }
    }

    #[tokio::test]
    async fn same_session_target_activity_accumulates() {
        let service = TabActivityService::default();
        service.set_now_for_testing(100);
        record(&service, "target-1", 1, "session-1", "navigate").await;
        service.set_now_for_testing(200);
        record(&service, "target-1", 1, "session-1", "snapshot").await;

        let records = service
            .snapshot_with(|_| async {
                live("target-1", 101, "https://example.com/current", "Current")
            })
            .await;
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].first_tool_at, 100);
        assert_eq!(records[0].last_tool_at, 200);
        assert_eq!(records[0].tool_count, 2);
        assert_eq!(
            records[0]
                .recent_tools
                .iter()
                .map(|event| event.name.as_str())
                .collect::<Vec<_>>(),
            vec!["navigate", "snapshot"]
        );
    }

    #[tokio::test]
    async fn missing_page_is_evicted() {
        let service = TabActivityService::default();
        record(&service, "target-1", 7, "session-1", "navigate").await;

        assert!(
            service
                .snapshot_with(|_| async { LivePageState::Missing })
                .await
                .is_empty()
        );
        assert!(
            service
                .snapshot_with(|_| async {
                    live("target-1", 107, "https://example.com", "Example")
                })
                .await
                .is_empty()
        );
    }

    #[tokio::test]
    async fn reused_page_id_with_another_target_is_evicted() {
        let service = TabActivityService::default();
        record(&service, "target-old", 1, "session-1", "snapshot").await;

        let records = service
            .snapshot_with(|_| async {
                live("target-new", 101, "https://example.com/new", "New tab")
            })
            .await;
        assert!(records.is_empty());
        assert!(
            service
                .snapshot_with(|_| async {
                    live("target-old", 101, "https://example.com/old", "Old tab")
                })
                .await
                .is_empty()
        );
    }

    #[tokio::test]
    async fn session_absence_and_refresh_failure_hide_but_preserve_activity() {
        let service = TabActivityService::default();
        record(&service, "target-1", 1, "session-1", "snapshot").await;

        assert!(service.snapshot(None).await.is_empty());
        assert!(
            service
                .snapshot_with(|_| async { LivePageState::Unavailable })
                .await
                .is_empty()
        );

        let records = service
            .snapshot_with(|_| async {
                live(
                    "target-1",
                    101,
                    "https://example.com/reconnected",
                    "Reconnected",
                )
            })
            .await;
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].url, "https://example.com/reconnected");
    }

    #[tokio::test]
    async fn disconnected_session_returns_immediately_without_pruning() {
        let service = TabActivityService::default();
        record(&service, "target-1", 1, "session-1", "snapshot").await;
        let session = BrowserSession::new(
            DisconnectedConnection::new(),
            BrowserSessionHooks::default(),
        );

        let Ok(records) = tokio::time::timeout(
            Duration::from_millis(100),
            service.snapshot(Some(session.as_ref())),
        )
        .await
        else {
            panic!("disconnected snapshot waited for PageManager reconnect");
        };
        assert!(records.is_empty());

        let records = service
            .snapshot_with(|_| async {
                live(
                    "target-1",
                    101,
                    "https://example.com/reconnected",
                    "Reconnected",
                )
            })
            .await;
        assert_eq!(records.len(), 1);
    }

    #[tokio::test]
    async fn concurrent_page_rebind_wins_over_an_older_refresh() -> anyhow::Result<()> {
        let service = TabActivityService::default();
        record(&service, "target-old", 1, "session-1", "snapshot").await;
        let connection = RebindingConnection::new();
        let session = BrowserSession::new(connection.clone(), BrowserSessionHooks::default());
        let initial = session.pages.list().await?;
        assert_eq!(initial[0].target_id.as_str(), "target-old");

        let snapshot = {
            let service = service.clone();
            let session = session.clone();
            tokio::spawn(async move { service.snapshot(Some(session.as_ref())).await })
        };
        connection.refresh_started.notified().await;
        let rebound = session.pages.list().await?;
        assert_eq!(rebound[0].target_id.as_str(), "target-new");
        connection.release_refresh.notify_one();

        let rows = snapshot.await?;
        assert!(rows.is_empty());
        let current = session
            .pages
            .get_info(PageId(1))
            .await
            .ok_or_else(|| anyhow::anyhow!("rebound page missing"))?;
        assert_eq!(current.target_id.as_str(), "target-new");
        Ok(())
    }

    #[tokio::test]
    async fn update_during_stale_validation_is_retried_instead_of_pruned() {
        let service = TabActivityService::default();
        record(&service, "target-1", 1, "session-1", "navigate").await;
        let validation_started = Arc::new(Notify::new());
        let release_validation = Arc::new(Notify::new());
        let calls = Arc::new(AtomicUsize::new(0));

        let snapshot = tokio::spawn({
            let service = service.clone();
            let validation_started = validation_started.clone();
            let release_validation = release_validation.clone();
            let calls = calls.clone();
            async move {
                service
                    .snapshot_with(move |_| {
                        let validation_started = validation_started.clone();
                        let release_validation = release_validation.clone();
                        let calls = calls.clone();
                        async move {
                            if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                                validation_started.notify_one();
                                release_validation.notified().await;
                                LivePageState::Missing
                            } else {
                                live("target-1", 101, "https://example.com/updated", "Updated")
                            }
                        }
                    })
                    .await
            }
        });

        validation_started.notified().await;
        tokio::time::sleep(Duration::from_millis(1)).await;
        record(&service, "target-1", 1, "session-2", "snapshot").await;
        release_validation.notify_one();

        let records = snapshot
            .await
            .unwrap_or_else(|error| panic!("snapshot failed: {error}"));
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].session_id, "session-2");
        assert_eq!(records[0].last_tool_name, "snapshot");
        assert_eq!(records[0].tool_count, 1);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn activity_records_are_capped_and_oldest_evicted() {
        let service = TabActivityService::default().with_limits(3, 0);
        for index in 0..5 {
            service.set_now_for_testing(1_000 + i64::from(index));
            record(
                &service,
                &format!("target-{index}"),
                index,
                "session-1",
                "navigate",
            )
            .await;
        }
        assert_eq!(service.retained_records().await, 3);
        assert_eq!(service.pruned_total(), 2);
        let records = service
            .snapshot_with(|_| async {
                live("target-4", 104, "https://example.com/4", "Four")
            })
            .await;
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].target_id, "target-4");
    }

    #[tokio::test]
    async fn unavailable_activity_expires_after_its_ttl() {
        let service = TabActivityService::default().with_limits(100, 10_000);
        service.set_now_for_testing(1_000);
        record(&service, "target-1", 1, "session-1", "snapshot").await;

        service.set_now_for_testing(5_000);
        assert!(
            service
                .snapshot_with(|_| async { LivePageState::Unavailable })
                .await
                .is_empty()
        );
        assert_eq!(service.retained_records().await, 1);

        service.set_now_for_testing(1_000 + 10_001);
        assert!(
            service
                .snapshot_with(|_| async { LivePageState::Unavailable })
                .await
                .is_empty()
        );
        assert_eq!(service.retained_records().await, 0);
        assert_eq!(service.pruned_total(), 1);
    }

    #[tokio::test]
    async fn confirmed_live_activity_survives_past_the_unavailable_ttl() {
        let service = TabActivityService::default().with_limits(100, 10_000);
        service.set_now_for_testing(1_000);
        record(&service, "target-1", 1, "session-1", "snapshot").await;
        service.set_now_for_testing(1_000 + 70_000);
        let records = service
            .snapshot_with(|_| async {
                live("target-1", 101, "https://example.com/current", "Current")
            })
            .await;
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].status, "idle");
        assert_eq!(service.retained_records().await, 1);
    }
}
