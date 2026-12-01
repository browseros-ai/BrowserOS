//! Keeps the agent's `run` scripts in the session's run journal while ultrafast skills are on,
//! so saving the session as a skill can compile it. Flow runs and scripts that may hold secrets
//! are never kept. The catalog `run` reaches it as an observer; the Playwright `run` calls
//! `keeps` and `keep` itself, since it bypasses the dispatcher.

use crate::{
    AppState,
    api::mcp::dispatch::ToolObserverContext,
    clock::now_epoch_ms,
    services::flow::{
        compose::is_flow_script,
        journal::{self as run_journal, JournalEntry, RETENTION},
    },
};
use futures_util::future::BoxFuture;
use serde_json::Value;
use std::{
    path::PathBuf,
    sync::atomic::{AtomicI64, Ordering},
};

const SWEEP_EVERY_MS: i64 = 60 * 60 * 1000;
static LAST_SWEEP_MS: AtomicI64 = AtomicI64::new(0);

/// Whether an agent's `run` script may be kept: only while ultrafast skills are on, and never a
/// flow's own script or one that may hold secrets. The same rule covers both kinds of `run`.
pub fn keeps(state: &AppState, code: &str) -> bool {
    state.ultrafast_enabled()
        && !is_flow_script(code)
        && !browseros_mcp::tools::sensitive::source_may_hold_secrets(code)
}

/// Appends one entry to the session's journal, sweeping expired journals at most once an hour.
pub async fn keep(dir: PathBuf, session: String, entry: JournalEntry) -> anyhow::Result<()> {
    let now = now_epoch_ms();
    let sweep = now - LAST_SWEEP_MS.load(Ordering::Relaxed) > SWEEP_EVERY_MS;
    if sweep {
        LAST_SWEEP_MS.store(now, Ordering::Relaxed);
    }
    tokio::task::spawn_blocking(move || {
        if sweep {
            run_journal::sweep(&dir, RETENTION);
        }
        run_journal::append(&dir, &session, &entry)
    })
    .await??;
    Ok(())
}

pub fn apply(context: ToolObserverContext<'_>) -> BoxFuture<'_, anyhow::Result<()>> {
    Box::pin(async move {
        let call = context.call;
        if call.tool().name != "run" || context.cancelled || call.identity.is_none() {
            return Ok(());
        }
        let Some(code) = call.raw_args.get("code").and_then(Value::as_str) else {
            return Ok(());
        };
        if !keeps(&call.state, code) {
            return Ok(());
        }
        let dir = call.state.config.browserclaw_dir.clone();
        let entry = JournalEntry::from_run(
            call.dispatch_id.to_string(),
            now_epoch_ms(),
            context.duration_ms,
            code,
            context
                .result
                .structured_content
                .as_ref()
                .unwrap_or(&Value::Null),
            context.result.is_error,
        );
        keep(dir, call.session_id.as_str().to_string(), entry).await
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use browseros_mcp::ToolResult;
    use serde_json::json;

    async fn observe_run(call: &crate::api::mcp::dispatch::ToolCall) -> anyhow::Result<()> {
        let result = ToolResult::text("done", Some(json!({ "value": 1 })));
        apply(ToolObserverContext {
            call,
            result: &result,
            cancelled: false,
            duration_ms: 3,
        })
        .await
    }

    #[tokio::test]
    async fn run_scripts_are_kept_only_while_ultrafast_is_on() -> anyhow::Result<()> {
        let call = crate::api::mcp::test_support::tool_call(
            "run",
            json!({ "code": "return await browser.tabs();" }),
        )
        .await?;
        let dir = call.state.config.browserclaw_dir.clone();
        let session = call.session_id.as_str().to_string();

        observe_run(&call).await?;
        assert!(run_journal::read(&dir, &session).is_empty());

        call.state.ultrafast.set(true);
        observe_run(&call).await?;
        assert_eq!(run_journal::read(&dir, &session).len(), 1);
        Ok(())
    }
}
