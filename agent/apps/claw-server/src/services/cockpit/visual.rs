use crate::{
    db::SessionTabLedger,
    error::{AppError, AppResult},
    ids::SessionId,
    services::{
        browser::BrowserService,
        cockpit::{TabActivityRecord, TabActivityService},
        sessions::{Session, Sessions},
    },
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use browseros_core::{
    PageId, TargetId, capture_holds::CaptureHolds, pages::PageInfo,
    screenshot::ScreenshotCaptureOptions,
};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::Duration,
};
use tokio::{sync::Mutex, time::timeout};

const CAPTURE_TIMEOUT: Duration = Duration::from_secs(2);
const CAPTURE_TASK_CONCURRENCY_LIMIT: usize = 2;

#[derive(Clone)]
struct CaptureCandidate {
    tab_id: i64,
    page_id: u32,
    target_id: String,
    url: String,
    last_activity_at: Option<i64>,
}

/// One tab a session has open, as live views address it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionTab {
    pub tab_id: i64,
    pub target_id: String,
    pub url: String,
}

#[derive(Default)]
struct InFlightCaptures {
    page_ids: Mutex<HashSet<u32>>,
}

impl InFlightCaptures {
    async fn begin(&self, page_id: u32) -> bool {
        let mut page_ids = self.page_ids.lock().await;
        if page_ids.len() >= CAPTURE_TASK_CONCURRENCY_LIMIT {
            return false;
        }
        page_ids.insert(page_id)
    }

    async fn finish(&self, page_id: u32) {
        self.page_ids.lock().await.remove(&page_id);
    }
}

/// Resolves a live session's current owned tab and captures it through browser-core's serialized screenshot path.
pub struct SessionVisualService {
    sessions: Arc<Sessions>,
    session_tabs: Arc<SessionTabLedger>,
    browser: Arc<BrowserService>,
    tab_activity: Arc<TabActivityService>,
    /// Entries retain the process-wide capture slot until the underlying CDP task resolves, even
    /// after caller timeout, so stuck tasks cannot escape the concurrency bound.
    in_flight: Arc<InFlightCaptures>,
    /// Desktop script calls reach native on the SDK's own connection, so
    /// both cameras share these holds by TabId, independent of local PageIds.
    pub(crate) native_holds: Arc<CaptureHolds>,
}

impl SessionVisualService {
    #[must_use]
    pub fn new(
        sessions: Arc<Sessions>,
        session_tabs: Arc<SessionTabLedger>,
        browser: Arc<BrowserService>,
        tab_activity: Arc<TabActivityService>,
        native_holds: Arc<CaptureHolds>,
    ) -> Arc<Self> {
        Arc::new(Self {
            sessions,
            session_tabs,
            browser,
            tab_activity,
            in_flight: Arc::new(InFlightCaptures::default()),
            native_holds,
        })
    }

    pub async fn capture(
        &self,
        session_id: &str,
        browser_tab_id: Option<i64>,
    ) -> AppResult<Option<Vec<u8>>> {
        let session_key = SessionId::new(session_id);
        let Some(session) = self.sessions.lookup(&session_key).await else {
            return Ok(None);
        };
        self.capture_with_session(&session, true, browser_tab_id)
            .await
    }

    /// The session's open, live tabs, the current one first: the order the preview picks from,
    /// so every live view agrees on which tab a session is "on".
    pub async fn ranked_tabs(&self, session_id: &str) -> AppResult<Vec<SessionTab>> {
        self.session_tabs.drain_writes().await;
        let Some(browser) = self.browser.session().await else {
            return Ok(Vec::new());
        };
        let pages = browser
            .pages
            .list()
            .await
            .map_err(|error| AppError::Internal(error.to_string()))?;
        let ownership = self
            .session_tabs
            .list_open_session_tabs(&[session_id.to_string()])
            .await?;
        let activity = self.tab_activity.reconcile_pages(&pages).await;
        Ok(
            rank_candidates(session_id, &ownership, &pages, &activity, None)
                .into_iter()
                .map(|candidate| SessionTab {
                    tab_id: candidate.tab_id,
                    target_id: candidate.target_id,
                    url: candidate.url,
                })
                .collect(),
        )
    }

    /// Captures through a teardown-owned session lease after live request resolution has stopped.
    pub async fn capture_for_session(&self, session: &Arc<Session>) -> AppResult<Option<Vec<u8>>> {
        self.capture_with_session(session, false, None).await
    }

    async fn capture_with_session(
        &self,
        session: &Arc<Session>,
        require_live_at_end: bool,
        browser_tab_id: Option<i64>,
    ) -> AppResult<Option<Vec<u8>>> {
        let session_id = session.id().as_str();
        self.session_tabs.drain_writes().await;
        let browser = match self.browser.session().await {
            Some(browser) => browser,
            None => return Ok(None),
        };
        let pages = browser
            .pages
            .list()
            .await
            .map_err(|error| AppError::Internal(error.to_string()))?;
        let ownership = self
            .session_tabs
            .list_open_session_tabs(&[session_id.to_string()])
            .await?;
        let activity = self.tab_activity.reconcile_pages(&pages).await;
        let Some(candidate) =
            select_candidate(session_id, &ownership, &pages, &activity, browser_tab_id)
        else {
            return Ok(None);
        };
        // A JavaScript dialog stalls the renderer: the capture would only wait on it while
        // holding the page.
        if browser
            .page_signals
            .pending_dialog(&PageId(candidate.page_id))
            .is_some()
        {
            return Ok(None);
        }
        let Ok(Some(permit)) = timeout(
            CAPTURE_TIMEOUT,
            self.native_holds.permit(
                &browser,
                browseros_core::TabId(candidate.tab_id),
                PageId(candidate.page_id),
            ),
        )
        .await
        else {
            return Ok(None);
        };
        if !self.in_flight.begin(candidate.page_id).await {
            return Ok(None);
        }

        let page_id = PageId(candidate.page_id);
        let check_page_id = page_id.clone();
        let target_id = TargetId::from(candidate.target_id);
        let options = ScreenshotCaptureOptions::replay();
        let capture_browser = browser.clone();
        let worker = tokio::spawn(async move {
            capture_browser
                .screenshot_for_target(page_id, &target_id, options)
                .await
        });
        // The HTTP handler can disappear when a card hides or changes tabs.
        // A detached supervisor owns cleanup: keep the slot until CDP finishes,
        // then release it even if the requester is gone or the worker panics.
        let in_flight = self.in_flight.clone();
        let mut capture = tokio::spawn(async move {
            let result = worker.await;
            in_flight.finish(candidate.page_id).await;
            result
        });
        let result = match timeout(CAPTURE_TIMEOUT, &mut capture).await {
            Ok(result) => result.map_err(AppError::from)?.map_err(AppError::from)?,
            Err(_) => {
                return Err(AppError::Internal(
                    "session preview capture timed out".to_string(),
                ));
            }
        }
        .map_err(|error| AppError::Internal(error.to_string()))?;
        let Some(capture) = result else {
            return Ok(None);
        };
        let bytes = STANDARD
            .decode(capture.data)
            .map_err(|error| AppError::Internal(format!("invalid screenshot data: {error}")))?;
        // A fill that started while the screenshot was taken holds the page
        // before it dispatches, so the image may show its card.
        if !permit.valid(&browser, check_page_id).await || bytes.is_empty() {
            return Ok(None);
        }

        self.session_tabs.drain_writes().await;
        let owns_tab = self
            .session_tabs
            .open_session_tab(session_id, candidate.tab_id)
            .await?
            .is_some();
        if !owns_tab
            || (require_live_at_end && !self.sessions.contains(&SessionId::new(session_id)).await)
        {
            return Ok(None);
        }
        Ok(Some(bytes))
    }
}

fn select_candidate(
    session_id: &str,
    ownership: &[crate::db::entities::session_tabs::Model],
    pages: &[PageInfo],
    activity: &[TabActivityRecord],
    browser_tab_id: Option<i64>,
) -> Option<CaptureCandidate> {
    rank_candidates(session_id, ownership, pages, activity, browser_tab_id)
        .into_iter()
        .next()
}

/// The session's owned tabs that are live pages, most recently used by a tool first.
fn rank_candidates(
    session_id: &str,
    ownership: &[crate::db::entities::session_tabs::Model],
    pages: &[PageInfo],
    activity: &[TabActivityRecord],
    browser_tab_id: Option<i64>,
) -> Vec<CaptureCandidate> {
    let pages_by_tab = pages
        .iter()
        .map(|page| (page.tab_id.0, page))
        .collect::<HashMap<_, _>>();
    let activity_by_incarnation = activity
        .iter()
        .filter(|record| record.session_id == session_id)
        .map(|record| {
            (
                (record.tab_id, record.page_id, record.target_id.as_str()),
                record.last_tool_at,
            )
        })
        .collect::<HashMap<_, _>>();
    let mut candidates = ownership
        .iter()
        .filter(|row| row.session_id == session_id)
        // Selection narrows session ownership; it never bypasses it or falls
        // back to a different tab under the pinned card's address/caption.
        .filter(|row| browser_tab_id.is_none_or(|tab_id| row.tab_id == tab_id))
        .filter_map(|row| {
            let page = pages_by_tab.get(&row.tab_id)?;
            Some(CaptureCandidate {
                tab_id: row.tab_id,
                page_id: page.page_id.0,
                target_id: page.target_id.as_str().to_string(),
                url: page.url.clone(),
                last_activity_at: activity_by_incarnation
                    .get(&(row.tab_id, page.page_id.0, page.target_id.as_str()))
                    .copied(),
            })
        })
        .collect::<Vec<_>>();
    candidates.sort_by(|left, right| {
        right
            .last_activity_at
            .cmp(&left.last_activity_at)
            .then_with(|| left.tab_id.cmp(&right.tab_id))
            .then_with(|| left.page_id.cmp(&right.page_id))
    });
    candidates
}

#[cfg(test)]
mod tests {
    use super::{InFlightCaptures, ScreenshotCaptureOptions};
    use browseros_core::screenshot::ScreenshotFormat;

    #[test]
    fn preview_capture_is_viewport_jpeg_without_annotations() {
        let options = ScreenshotCaptureOptions::replay();
        assert_eq!(options.format, Some(ScreenshotFormat::Jpeg));
        assert_eq!(options.quality, Some(50));
        assert_eq!(options.full_page, Some(false));
        assert_eq!(options.annotate, Some(false));
        assert_eq!(options.clip, None);
    }

    #[tokio::test]
    async fn page_capture_stays_single_flight_until_the_worker_finishes() {
        let captures = InFlightCaptures::default();
        assert!(captures.begin(7).await);
        assert!(!captures.begin(7).await);
        assert!(captures.begin(8).await);
        assert!(!captures.begin(9).await);

        captures.finish(7).await;
        assert!(captures.begin(9).await);
    }
}
