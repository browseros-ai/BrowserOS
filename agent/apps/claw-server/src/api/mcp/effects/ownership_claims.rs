use crate::AppState;
use crate::api::mcp::dispatch::ToolIdentity;
use browseros_core::{BrowserSession, PageId};
use std::sync::Arc;

/// Record creation activity and claim the SDK page for the session.
pub(crate) async fn record_new_page(
    state: &AppState,
    identity: &ToolIdentity,
    browser: Option<&Arc<BrowserSession>>,
    session_id: &str,
    page_id: u32,
    claimed_at: i64,
) {
    if let Some(browser) = browser
        && let Some(info) = browser.pages.get_info(PageId(page_id)).await
    {
        let target_id = info.target_id.as_str().to_string();
        state
            .tab_activity
            .record_tool(crate::services::cockpit::RecordToolInput {
                target_id: info.target_id,
                tab_id: info.tab_id.0,
                page_id,
                session_id: session_id.to_string(),
                agent_id: identity.session.convo_id().as_str().to_string(),
                slug: identity.agent.slug().to_string(),
                tool_name: "tabs".to_string(),
            })
            .await;
        state.session_tabs.enqueue_claim_tab_for_session(
            info.tab_id.0,
            Some(target_id),
            session_id.to_string(),
            identity.session.convo_id().as_str().to_string(),
            claimed_at,
        );
    }
    state
        .sessions
        .ownership()
        .claim_page(identity.ownership_key.clone(), PageId(page_id))
        .await;
}
