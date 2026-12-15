//! The settle between an MCP action and the diff it returns.
//!
//! The algorithm is core's [`wait_for_action_settle`]; this resolves the page through the
//! request's captured view first, so profile, pin, live context and target-incarnation
//! admission decide which page it waits on, and gives it the action budget.

use browseros_core::{
    BrowserView, CoreError, DocumentMark, PageId,
    settle::{SettleMode, SettleOptions, SettleOutcome, wait_for_action_settle as settle_page},
    timeouts,
};
use std::{str::FromStr, time::Duration};
use tokio::time::timeout;

/// Parse the `settleMode` / `maxSettleMs` tool arguments into core settle
/// options (agent09). Absent means today's behaviour: `quiet` mode against
/// core's arrival ceiling, additionally capped by the caller's remaining run
/// budget where one exists (core's `effective_ceiling`).
pub(crate) fn settle_options(
    mode: Option<&str>,
    max_settle_ms: Option<u64>,
) -> Result<SettleOptions, CoreError> {
    let mode = match mode {
        Some(mode) => SettleMode::from_str(mode).map_err(CoreError::Message)?,
        None => SettleMode::Quiet,
    };
    Ok(SettleOptions {
        mode,
        max_settle_ms: max_settle_ms.map(Duration::from_millis),
        quiet: timeouts::ACTION_SETTLE_DOM_QUIET,
    })
}

pub(crate) async fn wait_for_action_settle(
    pages: &BrowserView,
    page_id: PageId,
    mark: DocumentMark,
) -> SettleOutcome {
    let page = match timeout(
        timeouts::ACTION_SETTLE_CDP_CALL_TIMEOUT,
        pages.page_session(page_id.clone()),
    )
    .await
    {
        Ok(Ok(page)) => page,
        Ok(Err(error)) => {
            return SettleOutcome::Skipped {
                reason: error.to_string(),
            };
        }
        Err(_elapsed) => {
            return SettleOutcome::Skipped {
                reason: "the page did not answer before the settle could start".to_string(),
            };
        }
    };
    settle_page(
        &page,
        pages.signals(),
        &page_id,
        mark,
        timeouts::ACTION_SETTLE_DEFAULT_TIMEOUT,
    )
    .await
}
