//! Forwards a failed `run` as a redacted report, when every gate allows it.
//!
//! The observer holds no policy of its own. It gathers the inputs the reporter needs and
//! lets the reporter decide, so there is one place to read to know what can leave.

use crate::{
    AppState,
    api::mcp::dispatch::{ToolObserverContext, bounded_error_text, dispatch_error_text},
    clock::now_epoch_ms,
    services::neo::RunStatus,
};
use futures_util::future::BoxFuture;
use rmcp::model::CallToolResult;
use serde_json::Value;

/// The only tool this reports on. `evaluate_in_page` shares the sandbox and the scrubber but runs
/// at a far lower error rate, and would draw down the same daily budget.
const REPORTED_TOOL: &str = "run";

pub fn apply(context: ToolObserverContext<'_>) -> BoxFuture<'_, anyhow::Result<()>> {
    Box::pin(async move {
        if context.call.tool().name != REPORTED_TOOL {
            return Ok(());
        }
        if !context.result.is_error || context.cancelled {
            return Ok(());
        }

        let state = &context.call.state;
        // Cheap refusal before touching consent state or the database.
        if !state.error_reporter.is_configured() {
            return Ok(());
        }

        let Some(error) = dispatch_error_text(context.result) else {
            return Ok(());
        };

        report(state, &context.call.raw_args, &error, context.duration_ms).await;
        Ok(())
    })
}

/// The SDK marks both refusals and uncaught exceptions as errors. Even a
/// script-owned error can be a refusal, such as an unavailable method.
pub(in crate::api::mcp) async fn apply_playwright(
    state: &AppState,
    status: RunStatus,
    input: &Value,
    result: &CallToolResult,
    duration_ms: i64,
) {
    if status != RunStatus::Error || !state.error_reporter.is_configured() {
        return;
    }
    let Some(error) = result
        .structured_content
        .as_ref()
        .and_then(|v| v.get("error"))
    else {
        return;
    };
    if error["owner"] != "script" {
        return;
    }
    // The rendered text also contains console logs and unconfirmed writes.
    if matches!(
        error["code"].as_str(),
        Some("script_error" | "syntax_error" | "long_task" | "result_too_large")
    ) && let Some(message) = error["message"].as_str()
    {
        report(state, input, &bounded_error_text(message), duration_ms).await;
    }
}

async fn report(state: &AppState, input: &Value, error: &str, duration_ms: i64) {
    let Some(script) = input.get("code").and_then(Value::as_str) else {
        return;
    };
    let consent = state.analytics.get_state().await.consent;
    state
        .error_reporter
        .report_run_failure(consent, script, error, duration_ms, now_epoch_ms())
        .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        api::mcp::test_support::desktop_playwright_call,
        db::{Database, run_error_budget::RunErrorBudgetRepository},
        services::error_reporting::{
            Delivery, ErrorReporter, ErrorSink, GeneralErrorEvent, RunFailureEvent,
        },
    };
    use serde_json::json;
    use std::sync::{Arc, mpsc};

    struct Sink(mpsc::Sender<(RunFailureEvent, Delivery)>);

    impl ErrorSink for Sink {
        fn send(&self, event: RunFailureEvent, delivery: Delivery) {
            let _ = self.0.send((event, delivery));
        }

        fn send_error(&self, _: GeneralErrorEvent, _: Delivery) {
            panic!("unexpected general error");
        }
    }

    #[tokio::test]
    async fn playwright_reports_only_the_redacted_script_failure() -> anyhow::Result<()> {
        let input = json!({
            "code": "await page.locator('#private').fill('typed-secret'); throw new TypeError('visible-secret');",
            "session": "session-secret",
        });
        let mut state = desktop_playwright_call("run", input.clone()).await?.state;
        let dir = tempfile::tempdir()?;
        let db = Database::open(dir.path().join("budget.sqlite")).await?;
        let (tx, rx) = mpsc::channel();
        state.error_reporter = Arc::new(ErrorReporter::with_sink(
            Box::new(Sink(tx)),
            RunErrorBudgetRepository::new(db),
            "fixture".to_owned(),
            10,
        ));
        let failure = |owner: &str, code: &str| {
            let mut result = CallToolResult::structured_error(json!({
                "error": {"owner": owner, "code": code, "message": "TypeError: visible-secret (run:1:4)"}
            }));
            result.content = vec![rmcp::model::ContentBlock::text("console: log-secret")];
            result
        };
        let thrown = failure("script", "script_error");
        for (status, reply) in [
            (
                RunStatus::Ok,
                CallToolResult::structured(json!({"value": "visible-secret"})),
            ),
            (RunStatus::Cancelled, thrown.clone()),
            (RunStatus::Error, failure("host", "owner_has_control")),
            (RunStatus::Error, failure("script", "method_unavailable")),
            (RunStatus::Error, failure("host", "script_error")),
        ] {
            apply_playwright(&state, status, &input, &reply, 120).await;
        }
        assert!(rx.try_recv().is_err());
        apply_playwright(&state, RunStatus::Error, &input, &thrown, 120).await;
        assert_eq!(
            rx.try_recv()?,
            (
                RunFailureEvent {
                    script_fingerprint:
                        "await page.locator(<str>).fill(<str>);throw new TypeError(<str>);"
                            .to_owned(),
                    error_label: "engine:TypeError".to_owned(),
                    duration_bucket: "short",
                    install_id: "fixture".to_owned(),
                },
                Delivery::Sent
            )
        );
        state.analytics.set_consent(false).await?;
        apply_playwright(&state, RunStatus::Error, &input, &thrown, 120).await;
        assert!(rx.try_recv().is_err());
        Ok(())
    }
}
