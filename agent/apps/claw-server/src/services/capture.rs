//! [`LiveSessionTabs`] tells the shared `neo-screencast` hub which tabs a cockpit
//! viewer may watch for each MCP session.

use crate::{
    db::AuditLog,
    error::AppResult,
    ids::SessionId,
    services::{cockpit::SessionVisualService, sessions::Sessions},
};
use futures_util::future::BoxFuture;
use neo_screencast::{CaptureFailure, CaptureResult, SessionTabs};
use std::sync::Arc;

pub use neo_screencast::{
    CaptureHub, CaptureTab, CdpPortTransport, Frame, Quality, SessionView, Watch, Watcher, testing,
};

/// Production `SessionTabs`: liveness from the in-memory session map, existence from the audit,
/// and tabs from the same ranking the cockpit preview uses, so both agree on a session's current
/// tab. Only tabs the session has open claims on are offered, which are exactly the ones focus
/// emulation keeps rendering in the background.
pub struct LiveSessionTabs {
    sessions: Arc<Sessions>,
    audit_log: Arc<AuditLog>,
    visuals: Arc<SessionVisualService>,
}

impl LiveSessionTabs {
    #[must_use]
    pub fn new(
        sessions: Arc<Sessions>,
        audit_log: Arc<AuditLog>,
        visuals: Arc<SessionVisualService>,
    ) -> Self {
        Self {
            sessions,
            audit_log,
            visuals,
        }
    }

    async fn lookup(&self, session_id: &str) -> AppResult<Option<SessionView>> {
        if !self.sessions.contains(&SessionId::new(session_id)).await {
            let known = self.audit_log.get_task_summary(session_id).await?.is_some();
            return Ok(known.then(|| SessionView {
                live: false,
                tabs: Vec::new(),
            }));
        }
        let tabs = self
            .visuals
            .ranked_tabs(session_id)
            .await?
            .into_iter()
            .map(|tab| CaptureTab {
                tab_id: tab.tab_id,
                target_id: tab.target_id,
                url: tab.url,
            })
            .collect();
        Ok(Some(SessionView { live: true, tabs }))
    }
}

impl SessionTabs for LiveSessionTabs {
    fn view<'a>(
        &'a self,
        session_id: &'a str,
    ) -> BoxFuture<'a, CaptureResult<Option<SessionView>>> {
        Box::pin(async move {
            self.lookup(session_id)
                .await
                .map_err(|error| CaptureFailure::new(error.to_string()))
        })
    }
}
