//! Translates MCP page arguments for help and pursue before those handlers use host page ids.

use crate::AppState;
use browseros_core::{PageId, TabId};
use serde_json::Value;

/// Keep the agent's id for replies and the host's id for browser access.
pub(super) struct NamedPage {
    pub(super) said: i64,
    pub(super) page: PageId,
}

/// The SDK can create a tab on its own CDP connection before the host sees it.
pub(super) async fn host_page(state: &AppState, said: i64) -> Option<PageId> {
    let browser = state.browser.session().await?;
    browser.pages.list().await.ok()?;
    browser
        .pages
        .get_info_by_tab(TabId(said))
        .await
        .map(|page| page.page_id)
}

pub(super) async fn help_page(
    state: &AppState,
    raw_args: &Value,
) -> Result<NamedPage, &'static str> {
    let said = native_tab(raw_args).ok_or("neo.requestHelp requires a Playwright Page.")?;
    let page = host_page(state, said).await.ok_or(
        "That page is no longer open. Find an open Page with context.pages() and ask again.",
    )?;
    Ok(NamedPage { said, page })
}

pub(super) fn native_tab(raw_args: &Value) -> Option<i64> {
    raw_args
        .get("page")
        .and_then(Value::as_i64)
        .filter(|id| *id > 0)
}

// Run effects use the host's existing cache when correlating and retrying individual SDK steps.
pub(super) async fn page_for_tab(state: &AppState, tab_id: i64) -> Option<PageId> {
    let browser = state.browser.session().await?;
    browser
        .pages
        .get_info_by_tab(TabId(tab_id))
        .await
        .map(|page| page.page_id)
}
