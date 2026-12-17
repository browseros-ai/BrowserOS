//! A score-only reCAPTCHA (v3) that a site refused: watch the page's own calls, then buy passes.
//!
//! v3 has no widget. The site calls `grecaptcha.execute(key, {action})` when the person submits,
//! sends the token to its server, and refuses the submit when Google's score for this browser is
//! too low. Neo can't know the actions before the page asks, so the first call after a refusal
//! wraps `execute` in the page and records each call; the page's next submit still gets Google's
//! own token, which often passes. When the site refuses again and the caller solves again, Neo
//! buys one vendor token for each call the page made since, and the wrapper hands each to one
//! later call for its action: Google's tokens verify once. Every other call goes to Google.

use futures_util::future::join_all;
use serde::Deserialize;

use crate::{
    SolveCtx,
    page::CaptchaPage,
    page_failure,
    providers::CaptchaBackend,
    recaptcha::provider_failure,
    terminal,
    types::{
        Attempts, CaptchaKind, Challenge, FlowResult, PageError, RecaptchaParams, SolveAnswer,
        SolveMethod, SolveReason, SolveStatus, SolveStep, SolveTask,
    },
};

/// Installs the wrapper once per `grecaptcha` object and returns, then forgets, the calls the page
/// made since the last read. Each pass goes to one call for its action, under 100 s old (Google's
/// lasts 120 s); with none left, the call goes to Google.
const WATCH: &str = r#"/*neo:v3-watch*/(() => {
const mark = Symbol.for('neo.v3');
const g = window.grecaptcha;
const targets = [[g, false], [g && g.enterprise, true]].filter(([t]) => t && typeof t.execute === 'function');
if (!targets.length) return {ready: false, calls: []};
let s = window[mark];
if (!s) { s = {calls: [], pool: {}}; Object.defineProperty(window, mark, {value: s}); }
for (const [t, enterprise] of targets) {
    if (t.execute[mark]) continue;
    const real = t.execute;
    const execute = function (key, options) {
        if (typeof key !== 'string') return real.apply(this, arguments);
        const action = options && typeof options.action === 'string' ? options.action : '';
        s.calls.push({key, action, enterprise});
        const queue = s.pool[(enterprise ? 'e' : 's') + '|' + key + '|' + action] || [];
        while (queue.length && Date.now() - queue[0].at >= 100000) queue.shift();
        const pass = queue.shift();
        return pass ? Promise.resolve(pass.token) : real.apply(this, arguments);
    };
    execute[mark] = true;
    t.execute = execute;
}
return {ready: true, calls: s.calls.splice(0)};
})()"#;

#[derive(Debug, Deserialize, PartialEq, Eq, Hash, Clone)]
struct Call {
    key: String,
    action: String,
    enterprise: bool,
}

#[derive(Deserialize)]
struct Watch {
    ready: bool,
    calls: Vec<Call>,
}

/// Runaway guards on one solve, not a budget. BART's measured submit is 3 calls ("login" once,
/// "global" twice); these leave room for a submit that runs one action 3 times, while a page that
/// calls every second, or under 60 action names, can't spend the relay's 100 tasks a day per owner
/// on one sign-in. The earliest calls are kept: the refused submit came right after the last solve.
const PER_ACTION: usize = 3;
const PER_SOLVE: usize = 6;

fn pool_key(call: &Call) -> String {
    format!(
        "{}|{}|{}",
        if call.enterprise { "e" } else { "s" },
        call.key,
        call.action
    )
}

fn pool_script(passes: &[(String, String)]) -> String {
    let passes = serde_json::to_string(passes).unwrap_or_else(|_| "[]".into());
    format!(
        r#"/*neo:v3-pool*/(() => {{
const s = window[Symbol.for('neo.v3')];
if (!s) return false;
const at = Date.now();
for (const [key, token] of {passes}) (s.pool[key] = s.pool[key] || []).push({{token, at}});
return true;
}})()"#
    )
}

fn not_blocking() -> FlowResult {
    terminal(
        SolveStatus::AlreadyClear,
        SolveReason::NotBlocking,
        "The CAPTCHA widget is not blocking the page. Continue the task.",
    )
}

fn bought(attempts: u32) -> FlowResult {
    FlowResult {
        status: SolveStatus::TokenApplied,
        method: SolveMethod::Token,
        reason: SolveReason::AwaitingSubmit,
        attempts: Attempts {
            token: attempts,
            ..Default::default()
        },
        paid_tasks: 0,
        provider: None,
        cost_usd: 0.0,
        callback_ran: false,
        message: "Neo bought a fresh reCAPTCHA pass for each check the page runs on submit. Submit once now.".into(),
    }
}

pub(super) async fn solve<P: CaptchaPage, B: CaptchaBackend>(
    ctx: &SolveCtx<'_, P, B>,
    _challenge: &Challenge,
) -> FlowResult {
    let watch = match ctx.page.eval_main(WATCH).await {
        Ok(value) => serde_json::from_value::<Watch>(value).ok(),
        Err(error) => return page_failure(error),
    };
    let Some(watch) = watch.filter(|watch| watch.ready) else {
        return not_blocking();
    };
    // Names the family for the model's line, also when Neo only starts watching.
    ctx.lease
        .set_progress(Some(CaptchaKind::RecaptchaV3), SolveStep::Detecting);
    // One pass per call since the last solve: Neo can't tell which calls were the refused
    // submit's, a later heartbeat must not push them out, and each token verifies once.
    let asked = watch.calls.len();
    let mut calls: Vec<Call> = Vec::new();
    for call in watch.calls {
        if calls.len() < PER_SOLVE
            && calls.iter().filter(|kept| **kept == call).count() < PER_ACTION
        {
            calls.push(call);
        }
    }
    if calls.is_empty() {
        return not_blocking();
    }
    if !ctx.backend.is_configured() {
        return terminal(
            SolveStatus::NeedsHuman,
            SolveReason::NoProvider,
            "No CAPTCHA provider configured",
        );
    }
    let attempts = u32::try_from(calls.len()).unwrap_or(u32::MAX);
    ctx.lease
        .set_progress(Some(CaptchaKind::RecaptchaV3), SolveStep::Token);
    let tasks: Vec<SolveTask> = calls
        .iter()
        .map(|call| {
            SolveTask::RecaptchaToken(RecaptchaParams {
                website_url: ctx.page_url.clone(),
                website_key: call.key.clone(),
                invisible: true,
                enterprise: call.enterprise,
                enterprise_s: None,
                page_action: Some(call.action.clone()).filter(|action| !action.is_empty()),
                user_agent: ctx.user_agent.clone(),
                v3: true,
            })
        })
        .collect();
    let replies = join_all(
        tasks
            .iter()
            .map(|task| ctx.backend.solve(task, ctx.deadline, ctx.cancel)),
    )
    .await;
    let mut flow = bought(attempts);
    if calls.len() < asked {
        flow.message = format!(
            "{} The page asked {asked} times; Neo bought {} passes, at most {PER_ACTION} per action and {PER_SOLVE} in all.",
            flow.message,
            calls.len()
        );
    }
    for reply in &replies {
        ctx.record_payment(&mut flow, reply);
    }
    let mut passes = Vec::new();
    for (call, reply) in calls.iter().zip(&replies) {
        let (status, reason, message) = match reply {
            Ok(answer) => match &answer.answer {
                SolveAnswer::Token(token) if !token.trim().is_empty() => {
                    passes.push((pool_key(call), token.clone()));
                    continue;
                }
                _ => (
                    SolveStatus::NeedsHuman,
                    SolveReason::ProviderError,
                    "Expected a response token".to_owned(),
                ),
            },
            Err(error) => {
                let (status, reason) = provider_failure(error.kind);
                (status, reason, error.message.clone())
            }
        };
        return FlowResult {
            status,
            reason,
            message,
            ..flow
        };
    }
    // A new document has no watch state, so the passes never reach it.
    let stop = match ctx.page.eval_main(&pool_script(&passes)).await {
        Ok(serde_json::Value::Bool(true)) => return flow,
        Ok(_) => page_failure(PageError::Navigated),
        Err(error) => page_failure(error),
    };
    FlowResult {
        status: stop.status,
        reason: stop.reason,
        message: stop.message,
        ..flow
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex, MutexGuard};

    use serde_json::{Value, json};
    use tokio::time::{Duration, Instant};
    use tokio_util::sync::CancellationToken;

    use super::*;
    use crate::{
        events::{CaptchaEventBus, EventLog},
        reservation::TabReservations,
        types::{
            ChallengeState, DocumentId, FrameRef, ProviderAnswer, ProviderError, ProviderErrorKind,
            ProviderName, Rect,
        },
    };

    const KEY: &str = "6LeTestKeyTestKeyTestKeyTestKeyTestKey00";

    #[derive(Default)]
    struct State {
        calls: Vec<Value>,
        pooled: Vec<String>,
    }

    #[derive(Default)]
    struct FakePage(Mutex<State>);
    impl FakePage {
        fn state(&self) -> MutexGuard<'_, State> {
            self.0.lock().unwrap_or_else(|e| e.into_inner())
        }
        /// The page calls `grecaptcha.execute(KEY, {action})` once per action, as on a submit.
        fn submit(&self, actions: &[&str]) {
            let mut state = self.state();
            for action in actions {
                state
                    .calls
                    .push(json!({"key":KEY,"action":action,"enterprise":false}));
            }
        }
    }
    impl CaptchaPage for FakePage {
        async fn eval_main(&self, expression: &str) -> Result<Value, PageError> {
            let mut state = self.state();
            if expression.contains("neo:v3-watch") {
                let calls = std::mem::take(&mut state.calls);
                return Ok(json!({"ready":true,"calls":calls}));
            }
            if expression.contains("neo:v3-pool") {
                state.pooled.push(expression.to_owned());
                return Ok(json!(true));
            }
            Ok(Value::Null)
        }
        async fn document(&self) -> Result<DocumentId, PageError> {
            Ok(document())
        }
        async fn frames(&self) -> Result<Vec<FrameRef>, PageError> {
            Ok(vec![])
        }
        async fn eval_in_frame(&self, _: &FrameRef, _: &str) -> Result<Value, PageError> {
            Ok(Value::Null)
        }
        async fn click_at(&self, _: f64, _: f64) -> Result<(), PageError> {
            Ok(())
        }
        async fn screenshot_clip(&self, _: Rect) -> Result<String, PageError> {
            Ok(String::new())
        }
        async fn query_rect_in_frame(
            &self,
            _: &FrameRef,
            _: &str,
        ) -> Result<Option<Rect>, PageError> {
            Ok(None)
        }
    }

    #[derive(Default)]
    struct FakeBackend(Mutex<Vec<SolveTask>>);
    impl FakeBackend {
        fn tasks(&self) -> Vec<SolveTask> {
            self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
        }
    }
    impl CaptchaBackend for FakeBackend {
        fn is_configured(&self) -> bool {
            true
        }
        async fn solve(
            &self,
            task: &SolveTask,
            _: Instant,
            _: &CancellationToken,
        ) -> Result<ProviderAnswer, ProviderError> {
            self.0
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(task.clone());
            let action = match task {
                SolveTask::RecaptchaToken(p) => p.page_action.clone().unwrap_or_default(),
                _ => String::new(),
            };
            if action == "vendor_down" {
                return Err(ProviderError {
                    provider: None,
                    kind: ProviderErrorKind::NoBalance,
                    message: "no balance".into(),
                    charged: false,
                });
            }
            Ok(ProviderAnswer {
                answer: SolveAnswer::Token(format!("vendor-{action}'\"\\")),
                provider: ProviderName::Capsolver,
                task_id: Some("task-1".into()),
                cost_usd: Some(0.001),
            })
        }
    }

    fn document() -> DocumentId {
        DocumentId {
            url: "https://fixture.test/login".into(),
            loader_id: "doc-1".into(),
        }
    }

    async fn run(page: &FakePage, backend: &FakeBackend) -> anyhow::Result<FlowResult> {
        let reservations = Arc::<TabReservations>::default();
        let lease = reservations
            .try_reserve(7, "v3-test")
            .map_err(|_| anyhow::anyhow!("busy"))?;
        let events = EventLog::new(CaptchaEventBus::new(), "v3-test".into(), 7);
        let cancel = CancellationToken::new();
        Ok(solve(
            &SolveCtx {
                page,
                backend,
                payments: &Default::default(),
                events: &events,
                lease: &lease,
                cancel: &cancel,
                deadline: Instant::now() + Duration::from_secs(120),
                page_url: document().url,
                document: document(),
                user_agent: None,
                forced_method: None,
            },
            &Challenge {
                kind: CaptchaKind::RecaptchaV3,
                state: ChallengeState::WidgetOnly,
                frame: None,
                challenge_frame: None,
                host_frame: None,
                sitekey: Some(KEY.into()),
                invisible: false,
                enterprise: false,
                recaptcha_s: None,
                action: None,
                cdata: None,
                callback: None,
            },
        )
        .await)
    }

    fn bought(backend: &FakeBackend) -> Vec<(String, Option<String>, bool)> {
        backend
            .tasks()
            .into_iter()
            .filter_map(|task| match task {
                SolveTask::RecaptchaToken(p) => Some((p.website_key, p.page_action, p.v3)),
                _ => None,
            })
            .collect()
    }

    #[tokio::test]
    async fn tests_that_a_refused_v3_page_buys_nothing_until_its_own_submit_asks_again()
    -> anyhow::Result<()> {
        let page = FakePage::default();
        let backend = FakeBackend::default();
        let first = run(&page, &backend).await?;
        assert_eq!(
            (first.status, first.reason, first.paid_tasks),
            (SolveStatus::AlreadyClear, SolveReason::NotBlocking, 0)
        );
        assert!(backend.tasks().is_empty(), "the first solve only watches");
        assert!(page.state().pooled.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_a_second_refusal_buys_one_v3_pass_per_call_the_page_made()
    -> anyhow::Result<()> {
        let page = FakePage::default();
        let backend = FakeBackend::default();
        run(&page, &backend).await?;
        // The refused submit, then a heartbeat before the caller solves again.
        page.submit(&["login", "global", "global"]);
        page.submit(&["heartbeat"]);
        let second = run(&page, &backend).await?;
        assert_eq!(
            bought(&backend),
            vec![
                (KEY.into(), Some("login".into()), true),
                (KEY.into(), Some("global".into()), true),
                (KEY.into(), Some("global".into()), true),
                (KEY.into(), Some("heartbeat".into()), true),
            ]
        );
        assert_eq!(
            (
                second.status,
                second.reason,
                second.paid_tasks,
                second.attempts.token
            ),
            (SolveStatus::TokenApplied, SolveReason::AwaitingSubmit, 4, 4)
        );
        let pooled = page.state().pooled.clone();
        assert_eq!(pooled.len(), 1);
        let script = &pooled[0];
        for (key, token) in [
            (format!("s|{KEY}|login"), r#"vendor-login'\"\\"#),
            (format!("s|{KEY}|global"), r#"vendor-global'\"\\"#),
        ] {
            assert!(script.contains(&key), "{key} not pooled");
            assert!(script.contains(token), "{token} not escaped into the pool");
        }
        // Nothing more is bought until the page asks again.
        let third = run(&page, &backend).await?;
        assert_eq!(
            (third.reason, third.paid_tasks),
            (SolveReason::NotBlocking, 0)
        );
        assert_eq!(backend.tasks().len(), 4);
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_a_page_calling_every_second_or_under_many_names_buys_at_most_six_passes()
    -> anyhow::Result<()> {
        let page = FakePage::default();
        let backend = FakeBackend::default();
        run(&page, &backend).await?;
        // A submit that runs "global" 3 times, then a heartbeat every second for 90 s.
        page.submit(&["login", "global", "global", "global"]);
        page.submit(&["global"; 90]);
        let second = run(&page, &backend).await?;
        assert_eq!(
            bought(&backend),
            [
                vec![(KEY.into(), Some("login".into()), true)],
                vec![(KEY.into(), Some("global".into()), true); 3]
            ]
            .concat()
        );
        assert_eq!(second.paid_tasks, 4);
        assert!(
            second.message.contains("asked 94 times"),
            "{}",
            second.message
        );
        // 60 action names between two solves buy the first 6.
        let names: Vec<String> = (0..60).map(|n| format!("action{n}")).collect();
        page.submit(&names.iter().map(String::as_str).collect::<Vec<_>>());
        let third = run(&page, &backend).await?;
        assert_eq!(third.paid_tasks, 6);
        assert_eq!(bought(&backend).len(), 10);
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_a_heartbeat_before_the_refused_submit_leaves_the_submit_its_passes()
    -> anyhow::Result<()> {
        let page = FakePage::default();
        let backend = FakeBackend::default();
        run(&page, &backend).await?;
        page.submit(&["heartbeat"; 10]);
        page.submit(&["login", "global"]);
        let second = run(&page, &backend).await?;
        let actions: Vec<Option<String>> = bought(&backend).into_iter().map(|b| b.1).collect();
        assert!(actions.contains(&Some("login".into())), "{actions:?}");
        assert!(actions.contains(&Some("global".into())), "{actions:?}");
        assert_eq!(second.paid_tasks, 5);
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_a_failed_pass_still_counts_the_passes_bought_beside_it()
    -> anyhow::Result<()> {
        let page = FakePage::default();
        let backend = FakeBackend::default();
        run(&page, &backend).await?;
        page.submit(&["vendor_down", "login"]);
        let second = run(&page, &backend).await?;
        assert_eq!(
            (second.status, second.reason, second.paid_tasks),
            (SolveStatus::NeedsHuman, SolveReason::ProviderUnavailable, 1)
        );
        assert!(page.state().pooled.is_empty(), "no pass reaches the page");
        Ok(())
    }

    /// The page-side half in a real JS engine: the wrapper records each call, hands each pooled
    /// pass to one call for its action, and passes every other call to Google's own execute. A
    /// server that verifies each token once accepts a heartbeat's and then the sign-in's.
    #[test]
    fn tests_that_the_wrapper_serves_each_pass_once_and_passes_everything_else_through()
    -> anyhow::Result<()> {
        let pool = pool_script(&[
            (format!("s|{KEY}|login"), "vendor-login".into()),
            (format!("s|{KEY}|global"), "vendor-global-1".into()),
            (format!("s|{KEY}|global"), "vendor-global-2".into()),
        ]);
        let harness = format!(
            r#"
globalThis.window = globalThis;
window.grecaptcha = {{ execute: async (key, options) => 'google-' + options.action }};
const watch = () => {WATCH};
const first = watch();
const before = await grecaptcha.execute('{KEY}', {{action: 'login'}});
const second = watch();
const pooled = {pool};
const served = await grecaptcha.execute('{KEY}', {{action: 'login'}});
const again = await grecaptcha.execute('{KEY}', {{action: 'login'}});
const other = await grecaptcha.execute('{KEY}', {{action: 'other'}});
// A heartbeat's "global" call, then the sign-in's; the heartbeat's request reaches the server first.
const heartbeat = await grecaptcha.execute('{KEY}', {{action: 'global'}});
const signIn = await grecaptcha.execute('{KEY}', {{action: 'global'}});
const verified = new Set();
const verify = (token) => token.startsWith('vendor-') && !verified.has(token) && !!verified.add(token);
const accepted = [verify(heartbeat), verify(signIn)];
const widget = await grecaptcha.execute(0, {{action: 'login'}});
watch();
console.log(JSON.stringify({{ first, before, second, pooled, served, again, other, heartbeat, signIn, accepted, widget, third: watch() }}));
"#
        );
        let output = std::process::Command::new("node")
            .args(["--input-type=module", "-e"])
            .arg(harness)
            .output()?;
        anyhow::ensure!(
            output.status.success(),
            "node v3 wrapper test failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let got: Value = serde_json::from_slice(&output.stdout)?;
        assert_eq!(got["first"], json!({"ready":true,"calls":[]}));
        assert_eq!(got["before"], "google-login");
        assert_eq!(
            got["second"],
            json!({"ready":true,"calls":[{"key":KEY,"action":"login","enterprise":false}]})
        );
        assert_eq!(got["pooled"], true);
        assert_eq!(got["served"], "vendor-login");
        assert_eq!(got["again"], "google-login");
        assert_eq!(got["other"], "google-other");
        assert_eq!(
            (&got["heartbeat"], &got["signIn"]),
            (&json!("vendor-global-1"), &json!("vendor-global-2"))
        );
        assert_eq!(got["accepted"], json!([true, true]));
        assert_eq!(got["widget"], "google-login");
        assert_eq!(got["third"], json!({"ready":true,"calls":[]}));
        Ok(())
    }
}
