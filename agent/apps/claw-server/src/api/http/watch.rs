//! A trusted cockpit click can ask the owning profile's worker to focus one
//! currently claimed tab. The caller cannot choose a worker, window or script.
use super::{BROWSERCLAW_EXTENSION_ORIGIN, error};
use crate::{
    AppState,
    clock::now_epoch_ms,
    error::{CanonicalError, RequestId},
    ids::SessionId,
    services::{
        cockpit::{WatchAccess, WatchTarget},
        sessions::Session,
    },
};
use axum::{
    Extension, Json,
    extract::{Path, State},
    http::StatusCode,
};
use browseros_core::{
    BrowserSession, BrowserView, DEFAULT_PROFILE_DIRECTORY, NativeFeature, PageJs, ProtocolSession,
    TargetBinding, TargetIntent, TargetSource,
};
use claw_api::models::WatchSessionTabRequest;
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

const TIMEOUT: Duration = Duration::from_secs(5);

pub(super) fn access(state: &AppState) -> WatchAccess<'_> {
    WatchAccess {
        bindings: &state.targets,
        sdk: state.config.serves_playwright_run(),
        profile_choice: !state
            .withheld_features()
            .contains(NativeFeature::ProfileTargeting),
    }
}

pub(super) async fn focus(
    Extension(request_id): Extension<RequestId>,
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    Json(body): Json<Value>,
) -> Result<StatusCode, CanonicalError> {
    let unavailable = || {
        error(
            &request_id,
            StatusCode::CONFLICT,
            "watch_unavailable",
            "This tab is no longer available to watch.",
        )
    };
    // Generated models ignore unknown fields. Keep the whitelist at this boundary.
    if state.config.mode.is_hosted() || body.as_object().is_none_or(|object| object.len() != 2) {
        return Err(unavailable());
    }
    let request: WatchSessionTabRequest =
        serde_json::from_value(body).map_err(|_| unavailable())?;
    let cancel = CancellationToken::new();
    let _guard = cancel.clone().drop_guard();
    let id = SessionId::new(session_id);
    let expires_at = now_epoch_ms() + TIMEOUT.as_millis() as i64;
    // Keep ownership of an in-flight attach even if the HTTP request disappears.
    // Once its session ID arrives we can detach it without issuing a late focus.
    let task = tokio::spawn(async move {
        let session = state.sessions.lookup(&id).await?;
        let browser = state.browser.session().await?;
        let (binding, revision) = state.targets.execution_snapshot(&id).await.ok()?;
        let epoch = browser.connection().connection_epoch();
        let profiles = BrowserView::unbound(browser.clone(), None)
            .list_profiles()
            .await
            .ok()?;
        let pages = browser.pages.list().await.ok()?;
        let target = claimed_target(&state, &id, request.browser_tab_id, epoch, &pages).await?;
        let profile = target.saved_profile(&profiles)?;
        let source = target.source(&access(&state), binding.as_ref(), &profiles, profile)?;
        if target.token(id.as_str(), revision, &profile.directory)? != request.watch_token
            || browser.connection().connection_epoch() != epoch
        {
            return None;
        }
        let binding = match source {
            TargetSource::Default => None,
            TargetSource::Explicit => Some(binding.unwrap_or_else(|| TargetBinding {
                revision,
                intent: TargetIntent {
                    browser_profile_id: profile.browser_profile_id.clone(),
                    directory: profile.directory.clone(),
                    name: profile.name.clone(),
                    window: None,
                },
            })),
        };
        let view = BrowserView::capture_withholding(
            browser.clone(),
            binding,
            None,
            true,
            state.withheld_features(),
        )
        .await;
        let root = ProtocolSession::root(browser.connection()).at_connection_epoch();
        let watch = Watch {
            state,
            session,
            browser,
            view,
            root,
            revision,
            request,
        };
        watch.run(cancel, expires_at).await
    });
    tokio::time::timeout(TIMEOUT, task)
        .await
        .ok()
        .and_then(Result::ok)
        .flatten()
        .map(|()| StatusCode::NO_CONTENT)
        .ok_or_else(unavailable)
}

async fn claimed_target(
    state: &AppState,
    id: &SessionId,
    tab_id: i64,
    epoch: u64,
    pages: &[browseros_core::pages::PageInfo],
) -> Option<WatchTarget> {
    let mut matches = pages.iter().filter(|p| p.tab_id.0 == tab_id);
    let page = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    state.session_tabs.drain_writes().await;
    let row = state
        .session_tabs
        .open_session_tab(id.as_str(), tab_id)
        .await
        .ok()??;
    WatchTarget::claimed(&row, page, epoch)
}

struct Watch {
    state: AppState,
    session: Arc<Session>,
    browser: Arc<BrowserSession>,
    view: BrowserView,
    root: ProtocolSession,
    revision: u64,
    request: WatchSessionTabRequest,
}

impl Watch {
    async fn current(&self) -> Option<WatchTarget> {
        let scope = self.view.scope().ok()??;
        if scope.connection_epoch != self.root.connection_epoch() || !scope.profile.loaded {
            return None;
        }
        let pages = self.view.list_pages().await.ok()?.pages;
        // A scoped view hides foreign windows. A conflicting entry for the
        // same native ID must also rule out the jump.
        let windows = self.browser.windows.list().await.ok()?;
        let id = self.session.id();
        let state = &self.state;
        let implicit = scope.source == TargetSource::Default;
        // A second saved profile can appear while the original capture is still
        // live. Read the catalog before checking the claim and current plan.
        let implicit_profiles = if implicit && scope.profile.directory != DEFAULT_PROFILE_DIRECTORY
        {
            Some(
                BrowserView::unbound(self.browser.clone(), None)
                    .list_profiles()
                    .await
                    .ok()?,
            )
        } else {
            None
        };
        let target = claimed_target(
            state,
            id,
            self.request.browser_tab_id,
            scope.connection_epoch,
            &pages,
        )
        .await?;
        let mut owners = windows.iter().filter(|w| w.window_id == target.window.0);
        let owner = owners.next()?;
        if owners.next().is_some()
            || owner.window_type != "normal"
            || owner.browser_profile_id.as_deref() != Some(target.profile.as_str())
            || owner.live_browser_context_id.as_deref() != Some(target.context.as_str())
            || target.token(id.as_str(), self.revision, &scope.profile.directory)?
                != self.request.watch_token
            || state.targets.live_revision(id, implicit).await? != self.revision
            || !Arc::ptr_eq(&state.sessions.lookup(id).await?, &self.session)
            || self.session.operator_stop_requested()
            || self.session.child_token().is_cancelled()
            || !Arc::ptr_eq(&state.browser.session().await?, &self.browser)
            || self.browser.connection().connection_epoch() != target.epoch
        {
            return None;
        }
        if let Some(profiles) = implicit_profiles {
            if !access(state).is_implicit(&profiles, &scope.profile) {
                return None;
            }
        } else if scope.profile.directory != DEFAULT_PROFILE_DIRECTORY
            && !access(state).profile_choice
        {
            return None;
        }
        Some(target)
    }

    async fn worker(&self, target: &WatchTarget) -> Option<String> {
        let reply = self
            .root
            .send_value("Target.getTargets", json!({}))
            .await
            .ok()?;
        let origin = format!("{BROWSERCLAW_EXTENSION_ORIGIN}/");
        let mut workers = reply["targetInfos"].as_array()?.iter().filter(|w| {
            w["type"] == "service_worker"
                && w["browserContextId"] == target.context.as_str()
                && w["url"]
                    .as_str()
                    .is_some_and(|url| url.starts_with(&origin))
        });
        let id = workers.next()?["targetId"].as_str()?;
        (!id.is_empty() && workers.next().is_none()).then(|| id.to_string())
    }

    async fn run(&self, cancel: CancellationToken, expires_at: i64) -> Option<()> {
        let target = self.current().await?;
        let worker_id = self.worker(&target).await?;
        if cancel.is_cancelled() {
            return None;
        }
        let attached = self
            .root
            .send_value(
                "Target.attachToTarget",
                json!({"targetId":worker_id,"flatten":true}),
            )
            .await
            .ok()?;
        let session = attached["sessionId"].as_str()?;
        let focus = async {
            let worker = self
                .browser
                .protocol_session(session.into())
                .at_connection_epoch();
            if worker.connection_epoch() != target.epoch || self.worker(&target).await? != worker_id
            {
                return None;
            }
            self.current().await?;
            if cancel.is_cancelled() || now_epoch_ms() >= expires_at {
                return None;
            }
            let tab = self.request.browser_tab_id;
            let window = target.window.0;
            let expression = format!("globalThis.browserosWatchTab({tab},{window},{expires_at})");
            if !PageJs::page_world(&worker)
                .eval::<bool>(&expression)
                .await
                .ok()?
            {
                return None;
            }
            self.current().await?;
            Some(())
        };
        let confirmed = tokio::select! {
            _ = cancel.cancelled() => None,
            result = focus => result,
        };
        self.root
            .send_value("Target.detachFromTarget", json!({"sessionId":session}))
            .await
            .ok()?;
        confirmed
    }
}
