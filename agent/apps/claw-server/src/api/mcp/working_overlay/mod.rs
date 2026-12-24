//! Holds a page under the working overlay while a page-changing call acts on it.
use crate::{
    api::mcp::dispatch::{ToolCall, extract_page_id},
    services::page_hold::labels,
};
use browseros_core::{PageId, Ref};

/// Draws the overlay before the call runs. An error is the refusal to return instead of running
/// it: the person took the page over.
pub(super) async fn begin(call: &ToolCall) -> Result<(), String> {
    let page_hold = &call.state.page_hold;
    if !page_hold.enabled() {
        return Ok(());
    }
    let (Some(page), Some(identity), Some(browser)) = (
        extract_page_id(call).map(PageId),
        &call.identity,
        &call.browser_session,
    ) else {
        return Ok(());
    };
    let hint = match (call.tool().name, call.raw_args["ref"].as_str(), &call.view) {
        ("act", Some(ref_id), Some(view)) => match view.input(page.clone()).await {
            Ok(input) => input.target_hint(&Ref(ref_id.to_string()), false).await,
            Err(_) => None,
        },
        _ => None,
    };
    let label = labels::for_tool(
        call.tool().name,
        &call.raw_args,
        hint.as_ref().map(|hint| hint.name.as_str()),
    );
    page_hold
        .begin_action(
            browser,
            page,
            identity.session.id(),
            &call.dispatch_id,
            label,
            hint.and_then(|hint| hint.rect),
        )
        .await;
    // Drawing the shield can deliver a takeover that arrived during setup.
    let info = call
        .page_snapshot
        .as_ref()
        .ok_or("The page is no longer open")?;
    if call.state.neo.owner_has_control(info.tab_id) {
        return Err(crate::services::page_hold::person_control_message());
    }
    Ok(())
}

/// Release the overlay after a Pursue move, including cancellation.
pub(super) async fn end(call: &ToolCall) {
    if let Some(browser) = &call.browser_session {
        call.state
            .page_hold
            .end_dispatch(browser, &call.dispatch_id)
            .await;
    }
}

#[cfg(test)]
mod tests;
