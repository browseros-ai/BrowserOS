//! hCaptcha: press the widget's checkbox as a person would; when hCaptcha asks for more, buy a
//! token and put it where hCaptcha's own script puts a passed one: the widget's
//! `h-captcha-response` and `g-recaptcha-response` boxes, its checkbox frame's
//! `data-hcaptcha-response`, and the site's `data-callback`. Nothing is paid when the page has
//! no box that is this check's.

use std::{collections::HashSet, future::Future};

use serde_json::{Value, json};
use tokio::time::{Duration, Instant, sleep_until};

use super::{
    SolveCtx,
    config::ForcedMethod,
    page::CaptchaPage,
    providers::CaptchaBackend,
    types::{
        CaptchaEventName, CaptchaKind, Challenge, FlowResult, HcaptchaParams, PageError,
        ProviderError, ProviderErrorKind, Rect, SolveAnswer, SolveMethod, SolveReason, SolveStatus,
        SolveStep, SolveTask,
    },
};

pub const SUPPORTED: bool = true;
/// The egress relay's line for a task type it doesn't name.
pub(super) const CAPSOLVER_ESTIMATE_USD: f64 = 0.003;
const POLL: Duration = Duration::from_millis(250);
const VERIFY: Duration = Duration::from_secs(8);

// Runs in the main world of the document holding the widget. A widget is the box holding one
// checkbox frame (`#frame=checkbox` in its address) and its response boxes, or a `.h-captcha`
// container hCaptcha has not rendered into yet.
const WIDGET: &str = r#"
const all = (selector, root = document) => {
    const found = [...root.querySelectorAll(selector)];
    for (const e of root.querySelectorAll('*')) if (e.shadowRoot) found.push(...all(selector, e.shadowRoot));
    return found;
};
const FIELDS = 'textarea[name="h-captcha-response"], textarea[name="g-recaptcha-response"]';
const hash = f => { try { return new URLSearchParams(new URL(f.src).hash.slice(1)); } catch { return new URLSearchParams(); } };
const vendor = f => { try { return /(^|\.)hcaptcha\.com$/.test(new URL(f.src).hostname); } catch { return false; } };
const visible = e => !!e && e.isConnected && e.getBoundingClientRect().width > 0
    && e.getBoundingClientRect().height > 0 && e.checkVisibility({checkVisibilityCSS:true});
const frames = all('iframe').filter(vendor);
const checkboxes = frames.filter(f => hash(f).get('frame') === 'checkbox');
const boxOf = f => { for (let e = f.parentElement; e; e = e.parentElement) if (e.querySelector(FIELDS)) return e; return null; };
const widgets = checkboxes.map(f => ({frame:f, box:boxOf(f), key:hash(f).get('sitekey')}));
for (const box of all('.h-captcha[data-sitekey]'))
    if (!widgets.some(w => w.box && (box.contains(w.box) || w.box.contains(box))))
        widgets.push({frame:null, box, key:box.getAttribute('data-sitekey')});
const mine = widgets.filter(w => w.key && w.key === args.sitekey);
const widget = mine.length === 1 ? mine[0] : widgets.length === 1 ? widgets[0] : null;
const fields = widget?.box ? [...widget.box.querySelectorAll(FIELDS)] : [];
const holder = widget?.box?.closest('[data-sitekey]') || widget?.box || null;
"#;

const READ: &str = r#"
/* hcaptcha:read */
const tokens = [];
const push = v => { if (typeof v === 'string' && v.trim() && !tokens.includes(v.trim())) tokens.push(v.trim()); };
for (const e of fields) push(e.value);
push(widget?.frame?.getAttribute('data-hcaptcha-response'));
if (checkboxes.length === 1) { try { push(window.hcaptcha?.getResponse()); } catch {} }
return {tokens, href:location.href, sitekey:widget?.key || args.sitekey || null, fields:fields.length,
    invisible:!!widget?.frame && hash(widget.frame).get('size') === 'invisible'};
"#;

const APPLY: &str = r#"
/* hcaptcha:apply */
if (!fields.length) return {written:false};
const wasVisible = visible(widget.frame || widget.box);
for (const e of fields) {
    e.value = args.token;
    e.dispatchEvent(new Event('input', {bubbles:true}));
    e.dispatchEvent(new Event('change', {bubbles:true}));
}
widget.frame?.setAttribute('data-hcaptcha-response', args.token);
let callbackRan = false, callbackFailed = false;
const name = holder?.getAttribute('data-callback');
if (name) {
    try {
        let owner = window, fn = window;
        for (const k of name.split('.')) { owner = fn; fn = fn?.[k]; }
        if (typeof fn === 'function') { await fn.call(owner, args.token); callbackRan = true; }
        else callbackFailed = true;
    } catch { callbackFailed = true; }
}
// The puzzle hCaptcha opened sits over the page in its own box under <body>; close this
// widget's, as passing it would.
const id = widget.frame ? hash(widget.frame).get('id') : null;
const puzzles = frames.filter(f => hash(f).get('frame') === 'challenge');
for (const f of puzzles.filter(f => id ? hash(f).get('id') === id : puzzles.length === 1)) {
    let top = f;
    while (top.parentElement && top.parentElement !== document.body) top = top.parentElement;
    if (top !== f && !top.contains(widget.box) && !top.querySelector('form, input, button, select, textarea, a[href]'))
        top.style.display = 'none';
}
return {written:true, callbackRan, callbackFailed, wasVisible, token:args.token, sitekey:args.sitekey};
"#;

const VERIFY_JS: &str = r#"
/* hcaptcha:verify */
return {ready:document.readyState === 'complete',
    present:fields.length > 0 && fields.every(e => e.value === args.token),
    transition:args.wasVisible === true && !visible(widget?.frame || widget?.box),
    captchaFree:!all('.h-captcha, [name="h-captcha-response"]').length && !frames.length};
"#;

fn script(body: &str, args: &Value) -> String {
    format!("(async () => {{ const args = {args}; {WIDGET} {body} }})()")
}

type Terminal = (SolveStatus, SolveReason, String);

pub async fn solve<P: CaptchaPage, B: CaptchaBackend>(
    ctx: &SolveCtx<'_, P, B>,
    challenge: &Challenge,
) -> FlowResult {
    let mut result = super::terminal(SolveStatus::Failed, SolveReason::BrowserError, "");
    let terminal = run(ctx, challenge, &mut result)
        .await
        .unwrap_or_else(|error| {
            let (status, reason) = match error {
                PageError::Closed => (SolveStatus::Cancelled, SolveReason::TabClosed),
                PageError::Navigated => (SolveStatus::Cancelled, SolveReason::Navigated),
                PageError::Cancelled => (SolveStatus::Cancelled, SolveReason::CallerCancelled),
                PageError::Timeout => (SolveStatus::Failed, SolveReason::DeadlineExceeded),
                PageError::Browser(_) => (SolveStatus::Failed, SolveReason::BrowserError),
            };
            let message = "hCaptcha stopped; take a fresh snapshot before continuing.";
            (status, reason, message.into())
        });
    (result.status, result.reason, result.message) = terminal;
    result
}

async fn bounded<T, P: CaptchaPage, B: CaptchaBackend>(
    ctx: &SolveCtx<'_, P, B>,
    future: impl Future<Output = Result<T, PageError>>,
) -> Result<T, PageError> {
    tokio::select! {
        biased;
        _ = ctx.cancel.cancelled() => Err(PageError::Cancelled),
        _ = sleep_until(ctx.deadline) => Err(PageError::Timeout),
        value = future => value,
    }
}

async fn guard<P: CaptchaPage, B: CaptchaBackend>(
    ctx: &SolveCtx<'_, P, B>,
) -> Result<(), PageError> {
    if bounded(ctx, ctx.page.document()).await? != ctx.document {
        return Err(PageError::Navigated);
    }
    Ok(())
}

/// Runs `body` where the widget is, between two checks that the page is still the one asked about.
async fn eval<P: CaptchaPage, B: CaptchaBackend>(
    ctx: &SolveCtx<'_, P, B>,
    challenge: &Challenge,
    body: &str,
    args: &Value,
) -> Result<Value, PageError> {
    guard(ctx).await?;
    let expression = script(body, args);
    let value = match &challenge.host_frame {
        Some(frame) => bounded(ctx, ctx.page.eval_in_frame_main(frame, &expression)).await?,
        None => bounded(ctx, ctx.page.eval_main(&expression)).await?,
    };
    guard(ctx).await?;
    Ok(value)
}

fn tokens(state: &Value) -> impl Iterator<Item = &str> {
    state["tokens"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

fn fresh(state: &Value, prior: &HashSet<String>) -> bool {
    tokens(state).any(|token| !prior.contains(token))
}

fn flag(value: &Value, key: &str) -> bool {
    value[key].as_bool() == Some(true)
}

fn text(value: &Value, key: &str) -> Option<String> {
    value[key]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
}

fn attempt<P: CaptchaPage, B: CaptchaBackend>(
    ctx: &SolveCtx<'_, P, B>,
    result: &mut FlowResult,
    method: SolveMethod,
    step: SolveStep,
) {
    result.method = method;
    ctx.lease.set_progress(Some(CaptchaKind::Hcaptcha), step);
    ctx.events.emit(
        CaptchaEventName::Solving,
        json!({"type":"hcaptcha","method":method,"attempt":1}),
    );
}

async fn wait_fresh<P: CaptchaPage, B: CaptchaBackend>(
    ctx: &SolveCtx<'_, P, B>,
    challenge: &Challenge,
    args: &Value,
    prior: &HashSet<String>,
) -> Result<bool, PageError> {
    let until = Instant::now() + VERIFY;
    loop {
        if fresh(&eval(ctx, challenge, READ, args).await?, prior) {
            return Ok(true);
        }
        if Instant::now() >= until {
            return Ok(false);
        }
        pause(ctx, until).await?;
    }
}

async fn pause<P: CaptchaPage, B: CaptchaBackend>(
    ctx: &SolveCtx<'_, P, B>,
    until: Instant,
) -> Result<(), PageError> {
    bounded(ctx, async {
        sleep_until(until.min(Instant::now() + POLL)).await;
        Ok(())
    })
    .await
}

/// The one visible hCaptcha checkbox to press: in the challenge's own frame when detection named
/// it, else the only one on the page. Two with no hint press neither.
async fn checkbox<P: CaptchaPage, B: CaptchaBackend>(
    ctx: &SolveCtx<'_, P, B>,
    challenge: &Challenge,
) -> Result<Option<Rect>, PageError> {
    guard(ctx).await?;
    let frames: Vec<_> = bounded(ctx, ctx.page.frames())
        .await?
        .into_iter()
        .filter(|frame| {
            url::Url::parse(&frame.url).ok().is_some_and(|url| {
                url.host_str()
                    .is_some_and(|h| h == "hcaptcha.com" || h.ends_with(".hcaptcha.com"))
            })
        })
        .collect();
    let hinted: Vec<_> = frames
        .iter()
        .filter(|f| {
            challenge
                .frame
                .as_ref()
                .is_some_and(|h| h.frame_id == f.frame_id)
        })
        .collect();
    let mut rects = Vec::new();
    for frame in if hinted.is_empty() {
        frames.iter().collect()
    } else {
        hinted
    } {
        if let Some(rect) = bounded(ctx, ctx.page.query_rect_in_frame(frame, "#checkbox")).await?
            && [rect.x, rect.y, rect.width, rect.height]
                .iter()
                .all(|v| v.is_finite())
            && rect.width > 0.0
            && rect.height > 0.0
        {
            rects.push(rect);
        }
    }
    Ok(match rects.as_slice() {
        [rect] => Some(*rect),
        _ => None,
    })
}

async fn run<P: CaptchaPage, B: CaptchaBackend>(
    ctx: &SolveCtx<'_, P, B>,
    challenge: &Challenge,
    result: &mut FlowResult,
) -> Result<Terminal, PageError> {
    let args = json!({"sitekey": challenge.sitekey});
    // A token already on the page proves nothing: it may be expired or one Neo wrote before.
    let prior: HashSet<String> = tokens(&eval(ctx, challenge, READ, &args).await?)
        .map(str::to_owned)
        .collect();
    if ctx.forced_method != Some(ForcedMethod::Token)
        && let Some(rect) = checkbox(ctx, challenge).await?
    {
        result.attempts.checkbox = 1;
        attempt(ctx, result, SolveMethod::Checkbox, SolveStep::Checkbox);
        let (x, y) = rect.center();
        guard(ctx).await?;
        bounded(ctx, ctx.page.click_at(x, y)).await?;
        if wait_fresh(ctx, challenge, &args, &prior).await? {
            return Ok(passed());
        }
    }
    token(ctx, challenge, &args, &prior, result).await
}

fn passed() -> Terminal {
    let message = "hCaptcha passed after its checkbox; continue on the page.";
    (
        SolveStatus::Solved,
        SolveReason::CheckboxPassed,
        message.into(),
    )
}

async fn token<P: CaptchaPage, B: CaptchaBackend>(
    ctx: &SolveCtx<'_, P, B>,
    challenge: &Challenge,
    args: &Value,
    prior: &HashSet<String>,
    result: &mut FlowResult,
) -> Result<Terminal, PageError> {
    if !ctx.backend.is_configured() {
        let message =
            "hCaptcha still asks for a person and no provider is configured; ask for human help.";
        return Ok((
            SolveStatus::NeedsHuman,
            SolveReason::NoProvider,
            message.into(),
        ));
    }
    let state = eval(ctx, challenge, READ, args).await?;
    if fresh(&state, prior) {
        return Ok(passed());
    }
    let Some(website_key) = text(&state, "sitekey") else {
        let message = "No hCaptcha site key was found; ask for human help.";
        return Ok((
            SolveStatus::NeedsHuman,
            SolveReason::ChallengeNotPassed,
            message.into(),
        ));
    };
    if state["fields"].as_u64().unwrap_or(0) == 0 {
        return Ok(no_field());
    }
    let params = HcaptchaParams {
        website_url: text(&state, "href").unwrap_or_else(|| ctx.page_url.clone()),
        website_key,
        invisible: flag(&state, "invisible"),
    };
    result.attempts.token = 1;
    attempt(ctx, result, SolveMethod::Token, SolveStep::Token);
    result.paid_tasks = 1;
    let task = SolveTask::Hcaptcha(params);
    let answer = bounded(ctx, async {
        Ok(ctx.backend.solve(&task, ctx.deadline, ctx.cancel).await)
    })
    .await?;
    ctx.record_payment(result, &answer);
    let answer = match answer {
        Ok(answer) => answer.answer,
        Err(error) => return Ok(provider_failure(error)),
    };
    let SolveAnswer::Token(token) = answer else {
        return Ok(bad_answer());
    };
    if token.trim().is_empty() {
        return Ok(bad_answer());
    }
    let now = eval(ctx, challenge, READ, args).await?;
    if fresh(&now, prior) {
        return Ok(passed());
    }
    if now["sitekey"] != state["sitekey"] || now["fields"].as_u64().unwrap_or(0) == 0 {
        return Ok(unconfirmed());
    }
    ctx.lease
        .set_progress(Some(CaptchaKind::Hcaptcha), SolveStep::Verifying);
    let until = (Instant::now() + VERIFY).min(ctx.deadline);
    let apply = json!({"sitekey": state["sitekey"], "token": token});
    let applied = match tokio::time::timeout_at(until, eval(ctx, challenge, APPLY, &apply)).await {
        Ok(value) => value?,
        Err(_) => return Ok(unconfirmed()),
    };
    result.callback_ran = flag(&applied, "callbackRan");
    if !flag(&applied, "written") || flag(&applied, "callbackFailed") {
        return Ok(unconfirmed());
    }
    loop {
        let document = bounded(ctx, ctx.page.document()).await?;
        if document != ctx.document {
            let evidence = bounded(ctx, ctx.page.eval_main(&script(VERIFY_JS, &applied))).await?;
            if flag(&evidence, "ready") && flag(&evidence, "captchaFree") {
                return Ok(accepted());
            }
            return Err(PageError::Navigated);
        }
        let evidence = eval(ctx, challenge, VERIFY_JS, &applied).await?;
        if flag(&evidence, "transition") {
            return Ok(accepted());
        }
        if Instant::now() >= until {
            if !flag(&evidence, "present") {
                return Ok(unconfirmed());
            }
            let message = super::token_applied_message(result.callback_ran);
            return Ok((
                SolveStatus::TokenApplied,
                SolveReason::AwaitingSubmit,
                message,
            ));
        }
        pause(ctx, until).await?;
    }
}

fn accepted() -> Terminal {
    let message = "The page accepted the hCaptcha token; continue.";
    (
        SolveStatus::Solved,
        SolveReason::TokenAccepted,
        message.into(),
    )
}
fn no_field() -> Terminal {
    let message = "No hCaptcha response box on the page is this check's; nothing was paid. Take a fresh snapshot.";
    (
        SolveStatus::Failed,
        SolveReason::AcceptanceUnconfirmed,
        message.into(),
    )
}
fn unconfirmed() -> Terminal {
    let message =
        "hCaptcha's acceptance was not confirmed; take a fresh snapshot and retry the action.";
    (
        SolveStatus::Failed,
        SolveReason::AcceptanceUnconfirmed,
        message.into(),
    )
}
fn bad_answer() -> Terminal {
    let message = "The provider returned an unusable hCaptcha answer; ask for human help.";
    (
        SolveStatus::NeedsHuman,
        SolveReason::ProviderError,
        message.into(),
    )
}
fn provider_failure(error: ProviderError) -> Terminal {
    let (status, reason) = match error.kind {
        ProviderErrorKind::NotConfigured => (SolveStatus::NeedsHuman, SolveReason::NoProvider),
        ProviderErrorKind::Auth | ProviderErrorKind::NoBalance | ProviderErrorKind::Unsupported => {
            (SolveStatus::NeedsHuman, SolveReason::ProviderUnavailable)
        }
        ProviderErrorKind::SpendLimit => (SolveStatus::NeedsHuman, SolveReason::SpendLimitReached),
        ProviderErrorKind::Cancelled => (SolveStatus::Cancelled, SolveReason::CallerCancelled),
        _ => (SolveStatus::NeedsHuman, SolveReason::ProviderError),
    };
    let message = "hCaptcha provider unavailable; ask for human help.";
    (status, reason, message.into())
}

fn payload(task: &SolveTask, kind: &str) -> Result<Value, String> {
    let SolveTask::Hcaptcha(p) = task else {
        return Err("not an hCaptcha task".into());
    };
    let site = url::Url::parse(&p.website_url)
        .ok()
        .is_some_and(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some());
    if !site || p.website_key.trim().is_empty() {
        return Err("hCaptcha tasks need an HTTP URL and sitekey".into());
    }
    Ok(
        json!({"type":kind,"websiteURL":p.website_url,"websiteKey":p.website_key,"isInvisible":p.invisible}),
    )
}

/// https://docs.capsolver.com/en/guide/captcha/HCaptcha/ (the type its API still takes).
pub(super) fn capsolver_task(task: &SolveTask) -> Result<Value, String> {
    payload(task, "HCaptchaTaskProxyLess")
}

/// 2Captcha's `createTask` name for the same task.
pub(super) fn twocaptcha_task(task: &SolveTask) -> Result<Value, String> {
    payload(task, "HCaptchaTaskProxyless")
}

/// Both vendors answer with `gRecaptchaResponse`; 2Captcha also names it `token`.
pub(super) fn answer(task: &SolveTask, solution: &Value) -> Option<SolveAnswer> {
    if !matches!(task, SolveTask::Hcaptcha(_)) {
        return None;
    }
    text(solution, "gRecaptchaResponse")
        .or_else(|| text(solution, "token"))
        .map(SolveAnswer::Token)
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex, MutexGuard};

    use tokio_util::sync::CancellationToken;

    use super::*;
    use crate::{
        events::{CaptchaEventBus, EventLog},
        reservation::TabReservations,
        types::{ChallengeState, DocumentId, FrameRef, ProviderAnswer, ProviderName},
    };

    const KEY: &str = "10000000-ffff-ffff-ffff-000000000001";

    /// A page with one hCaptcha widget: `read` answers `tokens`, a click on the checkbox adds
    /// `click_token` when set, and `apply` records the token it was handed.
    #[derive(Default)]
    struct State {
        tokens: Vec<String>,
        click_token: Option<String>,
        fields: u64,
        clicks: u32,
        applied: Option<Value>,
    }

    #[derive(Default, Clone)]
    struct FakePage(Arc<Mutex<State>>);

    impl FakePage {
        fn state(&self) -> MutexGuard<'_, State> {
            self.0.lock().unwrap_or_else(|e| e.into_inner())
        }
    }

    fn args_of(expression: &str) -> Value {
        expression
            .strip_prefix("(async () => { const args = ")
            .and_then(|rest| {
                serde_json::Deserializer::from_str(rest)
                    .into_iter::<Value>()
                    .next()?
                    .ok()
            })
            .unwrap_or(Value::Null)
    }

    impl CaptchaPage for FakePage {
        async fn eval_main(&self, expression: &str) -> Result<Value, PageError> {
            let mut state = self.state();
            if expression.contains("hcaptcha:read") {
                return Ok(
                    json!({"tokens":state.tokens,"href":"https://shop.test/login",
                    "sitekey":KEY,"fields":state.fields,"invisible":false}),
                );
            }
            if expression.contains("hcaptcha:apply") {
                let args = args_of(expression);
                state.tokens = vec![args["token"].as_str().unwrap_or_default().to_owned()];
                state.applied = Some(args.clone());
                return Ok(
                    json!({"written":true,"callbackRan":true,"callbackFailed":false,
                    "wasVisible":true,"token":args["token"],"sitekey":KEY}),
                );
            }
            if expression.contains("hcaptcha:verify") {
                return Ok(
                    json!({"ready":true,"present":true,"transition":false,"captchaFree":false}),
                );
            }
            Err(PageError::Browser("unexpected script".into()))
        }
        async fn eval_in_frame_main(&self, _: &FrameRef, _: &str) -> Result<Value, PageError> {
            Err(PageError::Browser("no host frame".into()))
        }
        async fn eval_in_frame(&self, _: &FrameRef, _: &str) -> Result<Value, PageError> {
            Err(PageError::Browser("unexpected".into()))
        }
        async fn frames(&self) -> Result<Vec<FrameRef>, PageError> {
            Ok(vec![
                FrameRef {
                    frame_id: "top".into(),
                    url: "https://shop.test/login".into(),
                    rect: None,
                },
                checkbox_frame(),
            ])
        }
        async fn click_at(&self, _: f64, _: f64) -> Result<(), PageError> {
            let mut state = self.state();
            state.clicks += 1;
            if let Some(token) = state.click_token.clone() {
                state.tokens.push(token);
            }
            Ok(())
        }
        async fn screenshot_clip(&self, _: Rect) -> Result<String, PageError> {
            Err(PageError::Browser("unexpected".into()))
        }
        async fn query_rect_in_frame(
            &self,
            frame: &FrameRef,
            selector: &str,
        ) -> Result<Option<Rect>, PageError> {
            Ok(
                (frame.frame_id == "checkbox" && selector == "#checkbox").then_some(Rect {
                    x: 20.0,
                    y: 300.0,
                    width: 28.0,
                    height: 28.0,
                }),
            )
        }
        async fn document(&self) -> Result<DocumentId, PageError> {
            Ok(document())
        }
    }

    fn checkbox_frame() -> FrameRef {
        FrameRef {
            frame_id: "checkbox".into(),
            url: "https://newassets.hcaptcha.com/captcha/v1/abc/static/hcaptcha.html".into(),
            rect: None,
        }
    }

    fn document() -> DocumentId {
        DocumentId {
            url: "https://shop.test/login".into(),
            loader_id: "original".into(),
        }
    }

    struct FakeBackend {
        tasks: Mutex<Vec<SolveTask>>,
        configured: bool,
    }

    impl CaptchaBackend for FakeBackend {
        fn is_configured(&self) -> bool {
            self.configured
        }
        async fn solve_fresh<'a, F, Fut>(
            &'a self,
            _: F,
            _: Instant,
            _: &'a CancellationToken,
        ) -> Result<ProviderAnswer, ProviderError>
        where
            F: FnMut() -> Fut + Send + 'a,
            Fut: Future<Output = Option<SolveTask>> + Send + 'a,
        {
            Err(ProviderError {
                provider: None,
                kind: ProviderErrorKind::BadRequest,
                message: "unexpected".into(),
                charged: false,
            })
        }
        async fn solve(
            &self,
            task: &SolveTask,
            _: Instant,
            _: &CancellationToken,
        ) -> Result<ProviderAnswer, ProviderError> {
            self.tasks
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(task.clone());
            Ok(ProviderAnswer {
                answer: SolveAnswer::Token("P1_paid".into()),
                provider: ProviderName::Capsolver,
                task_id: Some("task".into()),
                cost_usd: Some(0.003),
            })
        }
    }

    async fn run(page: &FakePage, backend: &FakeBackend) -> anyhow::Result<FlowResult> {
        let reservations = Arc::<TabReservations>::default();
        let lease = reservations
            .try_reserve(42, "hcaptcha-test")
            .map_err(|_| anyhow::anyhow!("busy"))?;
        let events = EventLog::new(CaptchaEventBus::new(), "hcaptcha-test".into(), 42);
        let challenge = Challenge {
            kind: CaptchaKind::Hcaptcha,
            state: ChallengeState::Active,
            frame: Some(checkbox_frame()),
            challenge_frame: None,
            host_frame: None,
            sitekey: Some(KEY.into()),
            invisible: false,
            enterprise: false,
            recaptcha_s: None,
            action: None,
            cdata: None,
            callback: None,
        };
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
            &challenge,
        )
        .await)
    }

    fn backend() -> FakeBackend {
        FakeBackend {
            tasks: Mutex::default(),
            configured: true,
        }
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_a_checkbox_that_passes_pays_nothing() -> anyhow::Result<()> {
        let page = FakePage::default();
        {
            let mut state = page.state();
            state.fields = 2;
            state.tokens = vec!["expired".into()];
            state.click_token = Some("P1_free".into());
        }
        let backend = backend();
        let result = run(&page, &backend).await?;
        assert_eq!(
            (result.status, result.reason, result.method),
            (
                SolveStatus::Solved,
                SolveReason::CheckboxPassed,
                SolveMethod::Checkbox
            )
        );
        assert_eq!((page.state().clicks, result.paid_tasks), (1, 0));
        assert!(
            backend
                .tasks
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_empty()
        );
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_a_puzzle_after_the_click_gets_one_paid_token_in_the_widget()
    -> anyhow::Result<()> {
        let page = FakePage::default();
        page.state().fields = 2;
        let backend = backend();
        let result = run(&page, &backend).await?;
        assert_eq!(
            (
                result.status,
                result.reason,
                result.method,
                result.paid_tasks
            ),
            (
                SolveStatus::TokenApplied,
                SolveReason::AwaitingSubmit,
                SolveMethod::Token,
                1
            )
        );
        assert_eq!(
            backend
                .tasks
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_slice(),
            [SolveTask::Hcaptcha(HcaptchaParams {
                website_url: "https://shop.test/login".into(),
                website_key: KEY.into(),
                invisible: false,
            })]
        );
        let applied = page.state().applied.clone().unwrap_or_default();
        assert_eq!(applied["token"], json!("P1_paid"));
        assert!(result.callback_ran);
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_no_response_box_of_its_own_pays_nothing() -> anyhow::Result<()> {
        let page = FakePage::default();
        let backend = backend();
        let result = run(&page, &backend).await?;
        assert_eq!(
            (result.status, result.reason, result.paid_tasks),
            (SolveStatus::Failed, SolveReason::AcceptanceUnconfirmed, 0)
        );
        assert!(
            backend
                .tasks
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_empty()
        );
        Ok(())
    }

    #[test]
    fn tests_that_each_vendor_gets_its_own_hcaptcha_task_and_answer() -> anyhow::Result<()> {
        let task = SolveTask::Hcaptcha(HcaptchaParams {
            website_url: "https://shop.test/login".into(),
            website_key: KEY.into(),
            invisible: true,
        });
        let body = |kind: &str| json!({"type":kind,"websiteURL":"https://shop.test/login","websiteKey":KEY,"isInvisible":true});
        assert_eq!(
            capsolver_task(&task).map_err(anyhow::Error::msg)?,
            body("HCaptchaTaskProxyLess")
        );
        assert_eq!(
            twocaptcha_task(&task).map_err(anyhow::Error::msg)?,
            body("HCaptchaTaskProxyless")
        );
        assert_eq!(
            answer(
                &task,
                &json!({"gRecaptchaResponse":"P1_a","respKey":"E0_x"})
            ),
            Some(SolveAnswer::Token("P1_a".into()))
        );
        assert_eq!(
            answer(&task, &json!({"token":"P1_b"})),
            Some(SolveAnswer::Token("P1_b".into()))
        );
        assert_eq!(answer(&task, &json!({"token":" "})), None);
        let mut blank = task.clone();
        if let SolveTask::Hcaptcha(p) = &mut blank {
            p.website_key = " ".into();
        }
        assert!(capsolver_task(&blank).is_err() && twocaptcha_task(&blank).is_err());
        Ok(())
    }
}
