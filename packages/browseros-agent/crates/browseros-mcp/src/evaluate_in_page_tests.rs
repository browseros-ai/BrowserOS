//! Where `evaluate_in_page` and its `run` SDK routes send the agent's script, against a one-tab
//! fake browser, and what an old helper calling the removed `page.evaluate` gets back. World
//! selection itself is covered in `browseros_core::page_js`.
use crate::{
    framework::{BrowserToolDefaults, BrowserToolOptions, ToolCtx, ToolResult, execute_tool},
    output_file::create_browser_output_file_access,
    tools,
};
use browseros_cdp::{CdpError, CdpEvent, TargetedEvents};
use browseros_core::{BrowserSession, BrowserSessionHooks, BrowserView, CdpConnection, SessionId};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use std::{
    error::Error,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::{broadcast, mpsc};
use tokio_util::sync::CancellationToken;

type TestResult = Result<(), Box<dyn Error>>;

/// Appears only in the agent's script, so the evaluation carrying it is easy to find among the
/// readiness probes the tools also send.
const SCRIPT: &str = "40 + 2";
/// A script whose result is longer than the inline limit.
const LONG_RESULT: &str = "'x'.repeat(20000)";
const MEDIUM_RESULT: &str = "'x'.repeat(12000)";
const OVERRIDE_RESULT: &str = "'x'.repeat(200000)";
/// A script whose promise never settles, which the fake browser never answers.
const NEVER_SETTLES: &str = "new Promise(() => {})";
/// A script whose promise settles after `SLOW_AWAIT`, longer than the `timeout` passed with it.
const SLOW: &str = "new Promise(r => setTimeout(r, 8000))";
const SLOW_AWAIT: Duration = Duration::from_secs(8);

struct Native {
    evaluations: Mutex<Vec<Value>>,
    events: broadcast::Sender<Arc<CdpEvent>>,
    targeted: TargetedEvents,
}

impl Native {
    fn new() -> Arc<Self> {
        let (events, _) = broadcast::channel(8);
        Arc::new(Self {
            evaluations: Mutex::new(Vec::new()),
            events,
            targeted: TargetedEvents::default(),
        })
    }

    /// The `Runtime.evaluate` params that carried the agent's script, in order.
    fn scripts(&self) -> Vec<Value> {
        self.evaluations
            .lock()
            .map(|evaluations| {
                evaluations
                    .iter()
                    .filter(|params| {
                        params["expression"]
                            .as_str()
                            .is_some_and(|expression| expression.contains(SCRIPT))
                    })
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    fn reply(&self, method: &str, params: &Value) -> Result<Value, CdpError> {
        let tab = json!({"tabId":1,"targetId":"target-1","windowId":7,"url":"https://site.test/",
            "title":"t","isActive":true,"isLoading":false,"loadProgress":1.0,"isPinned":false,
            "isHidden":false});
        Ok(match method {
            "Browser.getTabs" => json!({"tabs": [tab]}),
            "Browser.getTabInfo" => json!({"tab": tab}),
            "Target.attachToTarget" => json!({"sessionId": "session-1"}),
            "Browser.getVersion" => json!({"product": "Chrome/155.0.8315.26"}),
            "Page.getFrameTree" => json!({"frameTree": {"frame": {"id": "target-1"}}}),
            // Readiness probes run in BrowserOS's isolated world.
            "Page.createIsolatedWorld" => json!({"executionContextId": 77}),
            "Runtime.evaluate" => {
                if let Ok(mut evaluations) = self.evaluations.lock() {
                    evaluations.push(params.clone());
                }
                let is_script = params["expression"]
                    .as_str()
                    .is_some_and(|expression| expression.contains(SCRIPT));
                for (script, length) in [
                    (LONG_RESULT, 20_000),
                    (MEDIUM_RESULT, 12_000),
                    (OVERRIDE_RESULT, 200_000),
                ] {
                    if params["expression"]
                        .as_str()
                        .is_some_and(|expression| expression.contains(script))
                    {
                        return Ok(
                            json!({"result": {"type": "string", "value": "x".repeat(length)}}),
                        );
                    }
                }
                if is_script {
                    json!({"result": {"type": "number", "value": 42}})
                } else {
                    json!({"result": {"type": "undefined"}})
                }
            }
            _ => json!({}),
        })
    }
}

impl CdpConnection for Native {
    fn send<'a>(
        &'a self,
        method: &'a str,
        params: Value,
        _session: Option<&'a SessionId>,
    ) -> BoxFuture<'a, Result<Value, CdpError>> {
        Box::pin(async move {
            await_like_the_page(&params).await;
            self.reply(method, &params)
        })
    }

    fn send_raw_json<'a>(
        &'a self,
        method: &'a str,
        params_json: &'a str,
        _session: Option<&'a SessionId>,
    ) -> BoxFuture<'a, Result<String, CdpError>> {
        Box::pin(async move {
            let params = serde_json::from_str(params_json)?;
            await_like_the_page(&params).await;
            let value = self.reply(method, &params)?;
            serde_json::to_string(&value).map_err(CdpError::from)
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

/// Holds a reply the way the page holds an awaited promise: forever for one that never settles,
/// `SLOW_AWAIT` for the slow one, which Chromium's `timeout` does not cut short.
async fn await_like_the_page(params: &Value) {
    let expression = params["expression"].as_str().unwrap_or_default();
    if expression.contains(NEVER_SETTLES) {
        std::future::pending::<()>().await;
    }
    if expression.contains(SLOW) {
        tokio::time::sleep(SLOW_AWAIT).await;
    }
}

fn ctx(native: &Arc<Native>) -> ToolCtx {
    let session = BrowserSession::new(native.clone(), BrowserSessionHooks::default());
    ToolCtx::new(BrowserToolOptions {
        browser: BrowserView::unbound(session, None),
        target: None,
        defaults: BrowserToolDefaults::default(),
        cancel: CancellationToken::new(),
        output_files: create_browser_output_file_access(),
        inner_call_hook: None,
        preloaded_helpers: Vec::new(),
    })
}

async fn call(ctx: &ToolCtx, def: crate::framework::ToolDef, args: Value) -> ToolResult {
    execute_tool(&def, args, ctx)
        .await
        .unwrap_or_else(|err| ToolResult::error(err.to_string()))
}

fn text(result: &ToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|block| match block {
            rmcp::model::ContentBlock::Text(text) => Some(text.text.clone()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn script_args() -> Value {
    json!({"page": 1, "code": format!("return {SCRIPT};")})
}

#[tokio::test]
async fn tests_that_evaluate_in_page_runs_the_script_in_the_main_world() -> TestResult {
    let native = Native::new();
    let result = call(
        &ctx(&native),
        tools::evaluate_in_page::definition(),
        script_args(),
    )
    .await;

    assert!(!result.is_error, "{}", text(&result));
    assert!(text(&result).contains("42"), "{}", text(&result));
    let scripts = native.scripts();
    assert_eq!(scripts.len(), 1, "{scripts:?}");
    assert!(scripts[0].get("contextId").is_none(), "{scripts:?}");
    assert_eq!(scripts[0]["userGesture"], json!(true));
    Ok(())
}

#[tokio::test]
async fn tests_that_run_sends_both_sdk_routes_to_the_main_world() -> TestResult {
    let native = Native::new();
    let code = format!(
        "const viaPage = await browser.page(1).evaluateInPage(() => {SCRIPT});
         const viaBrowser = await browser.evaluateInPage(1, {{ code: 'return {SCRIPT};' }});
         return [viaPage.value, viaBrowser.value];"
    );
    let result = call(
        &ctx(&native),
        tools::run::definition(),
        json!({"code": code, "timeout": 5000}),
    )
    .await;

    assert!(!result.is_error, "{}", text(&result));
    let scripts = native.scripts();
    assert_eq!(scripts.len(), 2, "{scripts:?}");
    assert!(
        scripts
            .iter()
            .all(|params| params.get("contextId").is_none()),
        "{scripts:?}"
    );
    Ok(())
}

#[tokio::test]
async fn tests_that_an_old_page_evaluate_call_is_pointed_at_evaluate_in_page() -> TestResult {
    let native = Native::new();
    let code = format!("return await browser.page(1).evaluate(() => {SCRIPT});");
    let result = call(
        &ctx(&native),
        tools::run::definition(),
        json!({"code": code, "timeout": 5000}),
    )
    .await;

    assert!(result.is_error, "{}", text(&result));
    assert!(
        text(&result).contains("evaluateInPage"),
        "{}",
        text(&result)
    );
    assert!(native.scripts().is_empty(), "{:?}", native.scripts());
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn tests_that_a_promise_that_never_settles_ends_at_the_ceiling() -> TestResult {
    let native = Native::new();
    let ctx = ctx(&native);
    let started = tokio::time::Instant::now();
    let result = call(
        &ctx,
        tools::evaluate_in_page::definition(),
        json!({"page": 1, "code": format!("return await {NEVER_SETTLES};"), "timeout": 1500}),
    )
    .await;

    assert!(result.is_error, "{}", text(&result));
    assert!(
        text(&result).contains("30000 ms ceiling"),
        "{}",
        text(&result)
    );
    assert!(text(&result).contains("poll"), "{}", text(&result));
    assert!(started.elapsed() >= Duration::from_secs(30));
    assert!(started.elapsed() < Duration::from_secs(31));

    let follow_up = call(&ctx, tools::evaluate_in_page::definition(), script_args()).await;
    assert!(!follow_up.is_error, "{}", text(&follow_up));
    assert!(text(&follow_up).contains("42"), "{}", text(&follow_up));
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn tests_that_awaited_time_within_the_ceiling_still_ignores_the_timeout() -> TestResult {
    let native = Native::new();
    let result = call(
        &ctx(&native),
        tools::evaluate_in_page::definition(),
        json!({"page": 1, "code": format!("await {SLOW}; return 7;"), "timeout": 1500}),
    )
    .await;

    assert!(!result.is_error, "{}", text(&result));
    Ok(())
}

#[tokio::test]
async fn evaluation_defaults_keep_medium_results_inline_and_clamp_large_overrides() -> TestResult {
    let native = Native::new();
    let context = ctx(&native);
    let medium = call(
        &context,
        tools::evaluate_in_page::definition(),
        json!({"page": 1, "code": format!("return {MEDIUM_RESULT};")}),
    )
    .await;
    assert!(!medium.is_error, "{}", text(&medium));
    assert_eq!(
        medium
            .structured_content
            .as_ref()
            .and_then(|data| data.get("value"))
            .and_then(Value::as_str)
            .map(str::len),
        Some(12_000)
    );
    let large = call(
        &context,
        tools::evaluate_in_page::definition(),
        json!({"page": 1, "code": format!("return {OVERRIDE_RESULT};"), "maxChars": 2000000}),
    )
    .await;
    assert!(!large.is_error);
    assert!(text(&large).contains("Evaluate result truncated at 150000 bytes"));
    assert_eq!(
        large
            .structured_content
            .as_ref()
            .and_then(|data| data.get("writtenToFile")),
        Some(&json!(true))
    );
    Ok(())
}

/// A run script reads the value itself, so it gets all of it rather than an excerpt plus a
/// file path it has no way to open.
#[tokio::test]
async fn tests_that_a_run_script_gets_a_long_result_whole() -> TestResult {
    let native = Native::new();
    let direct = call(
        &ctx(&native),
        tools::evaluate_in_page::definition(),
        json!({"page": 1, "code": format!("return {LONG_RESULT};")}),
    )
    .await;
    assert!(text(&direct).contains("truncated"), "{}", text(&direct));

    let code = format!(
        "const result = await browser.page(1).evaluateInPage(\"return {LONG_RESULT};\");
         return result.value.length;"
    );
    let result = call(
        &ctx(&native),
        tools::run::definition(),
        json!({"code": code, "timeout": 5000}),
    )
    .await;
    assert!(!result.is_error, "{}", text(&result));
    assert_eq!(
        result
            .structured_content
            .as_ref()
            .and_then(|data| data.get("value")),
        Some(&json!(20000))
    );
    Ok(())
}
