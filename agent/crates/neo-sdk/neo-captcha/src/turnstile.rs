use std::{collections::HashSet, fmt, future::Future};

use serde_json::{Value, json};
use tokio::time::{Duration, Instant, sleep_until};

use super::{
    SolveCtx,
    config::ForcedMethod,
    page::CaptchaPage,
    providers::CaptchaBackend,
    types::{
        Attempts, CaptchaEventName, CaptchaKind, Challenge, FlowResult, FrameRef, PageError,
        ProviderError, ProviderErrorKind, Rect, SolveAnswer, SolveMethod, SolveReason, SolveStatus,
        SolveStep, SolveTask, TurnstileParams,
    },
};

const POLL: Duration = Duration::from_millis(250);
const VERIFY: Duration = Duration::from_secs(6);

// All scripts run in MAIN; only apply mutates the page, after the document check.
const WIDGET: &str = r#"
// With a second Turnstile frame on the page (`args.frames`), a lone container or field may be the
// other widget's. Ours is then a container naming this sitekey, or the field of a widget whose frame
// URL names it (`args.widgetIds`): `#cf-chl-widget-<id>_response`, never found in a shadow root. The
// token fits every widget of its sitekey, so the one such field the page reaches is ours; two are refused.
const several = typeof args.frames === 'number' && args.frames > 1;
const reached = several && Array.isArray(args.widgetIds) ? args.widgetIds
    .map(id => document.getElementById('cf-chl-widget-' + id + '_response')).filter(Boolean) : [];
const own = reached.length === 1 ? reached[0] : null;
const widgets = [...document.querySelectorAll('.cf-turnstile')];
const widget = widgets.find(e => e.getAttribute('data-sitekey') === args.sitekey)
    || (!several && widgets.length === 1 && (args.sitekey == null
        || (widgets[0].getAttribute('data-sitekey') ?? args.sitekey) === args.sitekey) ? widgets[0] : null)
    || own?.closest?.('.cf-turnstile') || null;
const visible = e => !!e && e.isConnected && e.getBoundingClientRect().width > 0
    && e.getBoundingClientRect().height > 0 && getComputedStyle(e).visibility !== 'hidden';
// Our widget's response fields. With no container naming ours, the page's one field is ours unless
// another sitekey's container holds it (ours may sit in a shadow root or have no field).
const fields = () => {
    const field = 'input[name="cf-turnstile-response"]';
    if (own) return [own];
    if (widget) return [...widget.querySelectorAll(field)];
    if (several) return [];
    const all = [...document.querySelectorAll(field)];
    const box = all[0]?.closest?.('.cf-turnstile');
    const foreign = !!box && (box.getAttribute('data-sitekey') ?? args.sitekey) !== args.sitekey;
    return all.length === 1 && !foreign ? all : [];
};
"#;

const READ: &str = r#"
/* turnstile:read */
const tokens = [];
const push = value => {
    if (typeof value !== 'string') return;
    const trimmed = value.trim();
    if (trimmed && !tokens.includes(trimmed)) tokens.push(trimmed);
};
for (const input of document.querySelectorAll('input[name="cf-turnstile-response"]')) {
    push(input.value);
}
try { push(window.turnstile?.getResponse()); } catch {}
// Live: Turnstile itself holds the page's token and says it has not expired, so the widget passed
// on its own. A token Neo or anything else wrote into the field differs from Turnstile's own.
// Only when that token can be this challenge's: a container under another sitekey may hold it, and
// with two widgets getResponse() answers for whichever rendered last (`run` counts their frames).
let live = false;
try {
    const ref = widget ?? undefined;
    // A container under another sitekey may hold the passed token getResponse() reads: then
    // nothing names ours.
    const named = !!widget && widget.getAttribute('data-sitekey') === args.sitekey;
    const ours = named
        ? widgets.filter(e => e.getAttribute('data-sitekey') === args.sitekey).length === 1
        : !widgets.some(e => (e.getAttribute('data-sitekey') ?? args.sitekey) !== args.sitekey);
    const own = window.turnstile.getResponse(ref)?.trim();
    live = ours && !!own && tokens.every(token => token === own) && window.turnstile.isExpired(ref) === false;
} catch {}
const sitekey = widget?.getAttribute('data-sitekey') ?? args.sitekey;
return { tokens, sitekey,
    action: widget?.getAttribute('data-action') ?? args.action,
    cdata: widget?.getAttribute('data-cdata') ?? args.cdata,
    callback: widget?.getAttribute('data-callback') ?? args.callback,
    failed: !!widget?.querySelector('[data-error-code], [aria-invalid="true"]'), live };
"#;

const APPLY: &str = r#"
/* turnstile:apply */
let selector = null;
if (widget) {
    const path = [];
    for (let e = widget; e; e = e.parentElement) {
        path.unshift(e.tagName.toLowerCase() + ':nth-child(' + ([...e.parentNode.children].indexOf(e) + 1) + ')');
    }
    selector = path.join(' > ');
}
const wasVisible = visible(widget);
const inputs = fields();
for (const input of inputs) {
    input.value = args.token;
    input.dispatchEvent(new Event('input', {bubbles: true}));
    input.dispatchEvent(new Event('change', {bubbles: true}));
}
let callbackRan = false;
let callbackDeclared = !!(widget?.getAttribute('data-callback') ?? args.callback);
try {
    let owner = window, fn;
    const name = widget?.getAttribute('data-callback') ?? args.callback;
    if (name) {
        const parts = name.split('.');
        fn = parts.pop();
        for (const part of parts) owner = owner?.[part];
        fn = owner?.[fn];
    }
    // Some render integrations expose their widget records; closure-only callbacks are inaccessible.
    const seen = new Set();
    function find(value, depth = 0) {
        if (!value || typeof value !== 'object' || depth > 4 || seen.has(value) || seen.size >= 100) return null;
        seen.add(value);
        const entries = value instanceof Map ? [...value.values()] : Object.values(Object.getOwnPropertyDescriptors(value)).map(d => d.value);
        if (value.sitekey === args.sitekey && typeof value.callback === 'function') return value;
        for (const child of entries.slice(0, 100)) { const match = find(child, depth + 1); if (match) return match; }
        return null;
    }
    if (typeof fn !== 'function') { owner = find(window.turnstile); fn = owner?.callback; }
    callbackDeclared ||= typeof fn === 'function';
    if (typeof fn === 'function') { await fn.call(owner, args.token); callbackRan = true; }
} catch { callbackDeclared = true; }
return { written: inputs.length > 0, callbackRan, callbackDeclared, selector, wasVisible };
"#;

const TRANSITION: &str = r#"
/* turnstile:verify */
return { transition: args.wasVisible === true && !!args.selector && !visible(document.querySelector(args.selector)),
    ready: document.readyState === 'complete',
    captchaFree: !document.querySelector('.cf-turnstile, .g-recaptcha, .h-captcha, [name="cf-turnstile-response"], [name="g-recaptcha-response"], [name="h-captcha-response"], iframe[src*="challenges.cloudflare.com"], iframe[src*="recaptcha"], iframe[src*="hcaptcha"]')
        && !window._cf_chl_opt };
"#;

const PLACEABLE: &str = r#"
/* turnstile:placeable */
return fields().length > 0;
"#;

const TOKEN_PRESENT: &str = r#"
/* turnstile:token-present */
const inputs = fields();
return inputs.length > 0 && inputs.every(input => input.value === args.token);
"#;

fn script(body: &str, args: &Value) -> String {
    format!("(async () => {{ const args = {args}; {WIDGET} {body} }})()")
}

pub async fn solve<P: CaptchaPage, B: CaptchaBackend>(
    ctx: &SolveCtx<'_, P, B>,
    challenge: &Challenge,
) -> FlowResult {
    let mut result = FlowResult {
        status: SolveStatus::Failed,
        method: SolveMethod::None,
        reason: SolveReason::BrowserError,
        attempts: Attempts::default(),
        paid_tasks: 0,
        provider: None,
        cost_usd: 0.0,
        callback_ran: false,
        message: String::new(),
    };
    let (status, reason, message) = match run(ctx, challenge, &mut result).await {
        Ok(terminal) => terminal,
        Err(error) => {
            let (status, reason) = match error {
                PageError::Closed => (SolveStatus::Cancelled, SolveReason::TabClosed),
                PageError::Navigated => (SolveStatus::Cancelled, SolveReason::Navigated),
                PageError::Cancelled => (SolveStatus::Cancelled, SolveReason::CallerCancelled),
                PageError::Timeout => (SolveStatus::Failed, SolveReason::DeadlineExceeded),
                PageError::Browser(_) => (SolveStatus::Failed, SolveReason::BrowserError),
            };
            (
                status,
                reason,
                "Turnstile stopped; take a fresh snapshot before continuing.".into(),
            )
        }
    };
    result.status = status;
    result.reason = reason;
    result.message = message;
    result
}

type Terminal = (SolveStatus, SolveReason, String);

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

async fn checked<T, P: CaptchaPage, B: CaptchaBackend>(
    ctx: &SolveCtx<'_, P, B>,
    future: impl Future<Output = Result<T, PageError>>,
) -> Result<T, PageError> {
    guard(ctx).await?;
    let value = bounded(ctx, future).await?;
    guard(ctx).await?;
    Ok(value)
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

async fn read<P: CaptchaPage, B: CaptchaBackend>(
    ctx: &SolveCtx<'_, P, B>,
    challenge: &Challenge,
) -> Result<Value, PageError> {
    read_with(ctx, challenge, &Value::Null).await
}

/// `read` once the page's Turnstile frames are counted (`marks`): with two, a container that
/// doesn't name the challenge's sitekey lends it no callback.
async fn read_with<P: CaptchaPage, B: CaptchaBackend>(
    ctx: &SolveCtx<'_, P, B>,
    challenge: &Challenge,
    marks: &Value,
) -> Result<Value, PageError> {
    let mut args = json!(challenge);
    merge(&mut args, marks);
    checked(ctx, ctx.page.eval_main(&script(READ, &args))).await
}

fn merge(args: &mut Value, marks: &Value) {
    if let (Some(args), Some(marks)) = (args.as_object_mut(), marks.as_object()) {
        args.extend(marks.clone());
    }
}

/// Response tokens already present on the page when `run` starts.
///
/// An existing token proves nothing: it may be old, rejected by the site, or one Neo wrote on an
/// earlier call. Token values live in Rust memory for set-difference checks against later `READ`
/// responses (simpler than mutating the page or forwarding `prior` into every read script) and are
/// redacted in `Debug` so they never leak into logs, events, or messages.
#[derive(Default)]
struct PriorTokens(HashSet<String>);

impl fmt::Debug for PriorTokens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PriorTokens(<{} redacted>)", self.0.len())
    }
}

impl PriorTokens {
    fn from_read(state: &Value) -> Self {
        Self(read_tokens(state).map(str::to_owned).collect())
    }

    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn has_fresh(&self, state: &Value) -> bool {
        read_tokens(state).any(|token| !self.0.contains(token))
    }
}

fn read_tokens(value: &Value) -> impl Iterator<Item = &str> {
    value
        .get("tokens")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|token| !token.is_empty())
}

fn flag(value: &Value, key: &str) -> bool {
    value.get(key).and_then(Value::as_bool) == Some(true)
}

fn passed(result: &mut FlowResult) -> Terminal {
    let (method, reason) = if result.attempts.checkbox > 0 {
        (SolveMethod::Checkbox, SolveReason::CheckboxPassed)
    } else {
        (SolveMethod::AutoPass, SolveReason::AutoPassed)
    };
    result.method = method;
    (
        SolveStatus::Solved,
        reason,
        "Turnstile returned a passing response; continue on the page.".into(),
    )
}

fn attempt<P: CaptchaPage, B: CaptchaBackend>(
    ctx: &SolveCtx<'_, P, B>,
    result: &mut FlowResult,
    method: SolveMethod,
    step: SolveStep,
    number: u32,
) {
    result.method = method;
    ctx.lease.set_progress(Some(CaptchaKind::Turnstile), step);
    ctx.events.emit(
        CaptchaEventName::Solving,
        json!({"type": "turnstile", "method": method, "attempt": number}),
    );
}

async fn wait_token<P: CaptchaPage, B: CaptchaBackend>(
    ctx: &SolveCtx<'_, P, B>,
    challenge: &Challenge,
    prior: &PriorTokens,
    duration: Duration,
) -> Result<Value, PageError> {
    let until = Instant::now() + duration;
    let mut state = json!({"tokens": []});
    loop {
        match tokio::time::timeout_at(until, read(ctx, challenge)).await {
            Ok(value) => state = value?,
            Err(_) if Instant::now() >= ctx.deadline => return Err(PageError::Timeout),
            Err(_) => return Ok(state),
        }
        if prior.has_fresh(&state) || Instant::now() >= until {
            return Ok(state);
        }
        pause(ctx, until).await?;
        if Instant::now() >= until {
            return Ok(state);
        }
    }
}

/// Whether the browser's frames hold exactly one Turnstile widget. A failed lookup says no, which
/// takes the path every widget took before live tokens.
async fn one_widget<P: CaptchaPage, B: CaptchaBackend>(ctx: &SolveCtx<'_, P, B>) -> bool {
    widget_frames(ctx)
        .await
        .is_some_and(|frames| frames.len() == 1)
}

/// The top document's Turnstile frames (a shadow root's included): one inside another origin's
/// frame is beyond the page's `getResponse()`, so it never shares the page's token. `None` when the
/// lookup fails.
async fn widget_frames<P: CaptchaPage, B: CaptchaBackend>(
    ctx: &SolveCtx<'_, P, B>,
) -> Option<Vec<FrameRef>> {
    let frames = checked(ctx, ctx.page.frames()).await.ok()?;
    let Some(top) = frames.first().map(|frame| frame.frame_id.clone()) else {
        return Some(Vec::new());
    };
    let parents = ctx.page.frame_parent_ids().await.unwrap_or_default();
    Some(
        frames
            .into_iter()
            .filter(|frame| {
                cloudflare_frame(&frame.url)
                    && parents
                        .get(&frame.frame_id)
                        .is_none_or(|parent| *parent == top)
            })
            .collect(),
    )
}

/// What the page scripts need to tell our widget from another: how many Turnstile frames the page
/// has, and the widget ids of the frames whose URL names the challenge's sitekey
/// (`.../rch/<id>/<sitekey>/...`).
fn frame_marks(frames: Option<&[FrameRef]>, sitekey: &str) -> Value {
    let ids: Vec<&str> = frames
        .unwrap_or_default()
        .iter()
        .filter_map(|frame| {
            let path = frame.url.split(['?', '#']).next()?;
            let mut parts = path.split('/').skip_while(|part| *part != "rch").skip(1);
            let (id, key) = (parts.next()?, parts.next()?);
            (!id.is_empty() && key == sitekey).then_some(id)
        })
        .collect();
    json!({"frames": frames.map(<[FrameRef]>::len), "widgetIds": ids})
}

/// Another Turnstile is on the page and no field the page shows is this one's.
fn not_ours(what: &str) -> Terminal {
    (
        SolveStatus::Failed,
        SolveReason::NoResponseField,
        format!(
            "Another Turnstile is on this page and no field here is this one's, {what}; click this check's box or ask for human help."
        ),
    )
}

fn cloudflare_frame(raw: &str) -> bool {
    url::Url::parse(raw)
        .ok()
        .is_some_and(|url| url.host_str() == Some("challenges.cloudflare.com"))
}

async fn checkbox<P: CaptchaPage, B: CaptchaBackend>(
    ctx: &SolveCtx<'_, P, B>,
    challenge: &Challenge,
) -> Result<Option<Rect>, PageError> {
    let frames = checked(ctx, ctx.page.frames()).await?;
    let mut frames: Vec<_> = frames
        .into_iter()
        .filter(|frame| {
            url::Url::parse(&frame.url)
                .ok()
                .is_some_and(|url| url.host_str() == Some("challenges.cloudflare.com"))
        })
        .collect();
    if let Some(hint) = &challenge.frame {
        if frames.iter().any(|frame| frame.frame_id == hint.frame_id) {
            frames.retain(|frame| frame.frame_id == hint.frame_id);
        } else if frames.len() != 1 {
            return Ok(None);
        }
    }
    for frame in frames {
        if let Some(rect) = checked(
            ctx,
            ctx.page.query_rect_in_frame(&frame, "input[type=checkbox]"),
        )
        .await?
            && [rect.x, rect.y, rect.width, rect.height]
                .iter()
                .all(|v| v.is_finite())
            && rect.width > 0.0
            && rect.height > 0.0
        {
            return Ok(Some(rect));
        }
    }
    Ok(None)
}

fn checkbox_click_point(rect: Rect) -> Option<(f64, f64)> {
    let (x, y) = rect.center();
    let x = x + rand::random_range(-1.0..=1.0) * (rect.width * 0.1).min(1.5);
    let y = y + rand::random_range(-1.0..=1.0) * (rect.height * 0.1).min(1.5);
    (x >= 0.0 && y >= 0.0).then_some((x, y))
}

async fn click_and_verify<P: CaptchaPage, B: CaptchaBackend>(
    ctx: &SolveCtx<'_, P, B>,
    challenge: &Challenge,
    prior: &PriorTokens,
    point: (f64, f64),
    result: &mut FlowResult,
) -> Result<bool, PageError> {
    result.attempts.checkbox += 1;
    attempt(
        ctx,
        result,
        SolveMethod::Checkbox,
        SolveStep::Checkbox,
        result.attempts.checkbox,
    );
    checked(ctx, ctx.page.click_at(point.0, point.1)).await?;
    let state = wait_token(ctx, challenge, prior, VERIFY).await?;
    Ok(prior.has_fresh(&state))
}

async fn run<P: CaptchaPage, B: CaptchaBackend>(
    ctx: &SolveCtx<'_, P, B>,
    challenge: &Challenge,
    result: &mut FlowResult,
) -> Result<Terminal, PageError> {
    if challenge.kind != CaptchaKind::Turnstile {
        return Ok((
            SolveStatus::Unsupported,
            SolveReason::UnsupportedType,
            "Only ordinary Turnstile widgets are supported by this flow.".into(),
        ));
    }
    guard(ctx).await?;
    // Snapshot tokens already in the page from a completed read so a stale, rejected, or
    // previously applied token never short-circuits the flow into a false pass. Never fall back
    // to an empty prior on a slow read.
    let initial = read(ctx, challenge).await?;
    let prior = PriorTokens::from_read(&initial);
    if ctx.forced_method == Some(ForcedMethod::Token) {
        return token(ctx, challenge, &prior, Some(initial), result).await;
    }
    // The widget passed before this call: the page needs nothing more, and a paid token would only
    // replace a good one. Only on a page with one Turnstile frame: the page can't tell which widget
    // getResponse() answered for (no field, a custom field, a closed shadow root), the frames can.
    if flag(&initial, "live")
        && one_widget(ctx).await
        && let Some(own) = prior.0.iter().next()
        && ctx.lease.first_pass(&ctx.document, own)
    {
        attempt(ctx, result, SolveMethod::AutoPass, SolveStep::AutoPass, 1);
        return Ok(passed(result));
    }

    if prior.is_empty() {
        attempt(ctx, result, SolveMethod::AutoPass, SolveStep::AutoPass, 1);
        let state = wait_token(ctx, challenge, &prior, Duration::from_secs(8)).await?;
        if prior.has_fresh(&state) {
            return Ok(passed(result));
        }

        for _ in 0..2 {
            let until = Instant::now() + VERIFY;
            let rect = loop {
                let state = match tokio::time::timeout_at(until, read(ctx, challenge)).await {
                    Ok(value) => value?,
                    Err(_) if Instant::now() >= ctx.deadline => return Err(PageError::Timeout),
                    Err(_) => break None,
                };
                if prior.has_fresh(&state) {
                    return Ok(passed(result));
                }
                let rect = match tokio::time::timeout_at(until, checkbox(ctx, challenge)).await {
                    Ok(value) => value?,
                    Err(_) if Instant::now() >= ctx.deadline => return Err(PageError::Timeout),
                    Err(_) => break None,
                };
                if let Some(rect) = rect {
                    break Some(rect);
                }
                if Instant::now() >= until {
                    break None;
                }
                pause(ctx, until).await?;
                if Instant::now() >= until {
                    break None;
                }
            };
            let Some(rect) = rect else {
                break;
            };
            let Some(point) = checkbox_click_point(rect) else {
                break;
            };
            if click_and_verify(ctx, challenge, &prior, point, result).await? {
                return Ok(passed(result));
            }
        }
    } else if let Some(rect) = checkbox(ctx, challenge).await?
        && let Some(point) = checkbox_click_point(rect)
        && click_and_verify(ctx, challenge, &prior, point, result).await?
    {
        return Ok(passed(result));
    }

    token(ctx, challenge, &prior, None, result).await
}

async fn token<P: CaptchaPage, B: CaptchaBackend>(
    ctx: &SolveCtx<'_, P, B>,
    challenge: &Challenge,
    prior: &PriorTokens,
    initial: Option<Value>,
    result: &mut FlowResult,
) -> Result<Terminal, PageError> {
    let configured = ctx.backend.is_configured();
    let state = match initial {
        Some(state) => state,
        None => read(ctx, challenge).await?,
    };
    if prior.has_fresh(&state) {
        return Ok(passed(result));
    }
    if !configured {
        return Ok((
            SolveStatus::NeedsHuman,
            if flag(&state, "failed") {
                SolveReason::ChallengeNotPassed
            } else {
                SolveReason::NoProvider
            },
            "Turnstile is still blocked and no provider is configured; ask for human help.".into(),
        ));
    }
    let Some(key) = state
        .get("sitekey")
        .and_then(Value::as_str)
        .filter(|key| !key.trim().is_empty())
    else {
        return Ok((
            SolveStatus::NeedsHuman,
            SolveReason::ChallengeNotPassed,
            "No Turnstile site key was found; ask for human help.".into(),
        ));
    };
    let params = TurnstileParams {
        website_url: ctx.page_url.clone(),
        website_key: key.into(),
        action: state
            .get("action")
            .and_then(Value::as_str)
            .map(str::to_owned),
        cdata: state
            .get("cdata")
            .and_then(Value::as_str)
            .map(str::to_owned),
    };
    // With another Turnstile on the page, a token can go only into a field the page shows is ours:
    // check before paying for one.
    let frames = widget_frames(ctx).await;
    if frames.as_ref().is_some_and(|frames| frames.len() > 1) {
        let mut args = state.clone();
        merge(&mut args, &frame_marks(frames.as_deref(), key));
        let placeable = checked(ctx, ctx.page.eval_main(&script(PLACEABLE, &args))).await?;
        if placeable.as_bool() != Some(true) {
            return Ok(not_ours("so no token was bought"));
        }
    }
    result.attempts.token += 1;
    attempt(
        ctx,
        result,
        SolveMethod::Token,
        SolveStep::Token,
        result.attempts.token,
    );
    result.paid_tasks = 1;
    let answer = bounded(ctx, async {
        Ok(ctx
            .backend
            .solve(&SolveTask::TurnstileToken(params), ctx.deadline, ctx.cancel)
            .await)
    })
    .await?;
    ctx.record_payment(result, &answer);
    let answer = match answer {
        Ok(answer) => answer,
        Err(error) => return Ok(provider_failure(error)),
    };
    guard(ctx).await?;
    let SolveAnswer::Token(token) = answer.answer else {
        return Ok((
            SolveStatus::NeedsHuman,
            SolveReason::ProviderError,
            "Provider returned an unusable Turnstile answer; ask for human help.".into(),
        ));
    };
    if token.trim().is_empty() {
        return Ok((
            SolveStatus::NeedsHuman,
            SolveReason::ProviderError,
            "Provider returned an empty Turnstile token; ask for human help.".into(),
        ));
    }
    // Counted now, after the provider call: a token is written only where the page shows it is ours.
    let frames = widget_frames(ctx).await;
    let marks = frame_marks(frames.as_deref(), key);
    let several = frames.as_ref().is_some_and(|frames| frames.len() > 1);
    let fresh = read_with(ctx, challenge, &marks).await?;
    if prior.has_fresh(&fresh) {
        return Ok(passed(result));
    }
    if fresh.get("sitekey") != state.get("sitekey") {
        return Ok((
            SolveStatus::Failed,
            SolveReason::AcceptanceUnconfirmed,
            "Turnstile changed during the provider request; take a fresh snapshot.".into(),
        ));
    }
    let mut args = fresh;
    if let Some(fields) = args.as_object_mut() {
        fields.remove("tokens");
    }
    args["token"] = json!(token);
    merge(&mut args, &marks);
    guard(ctx).await?;
    ctx.lease
        .set_progress(Some(CaptchaKind::Turnstile), SolveStep::Verifying);
    let until = Instant::now() + VERIFY;
    let applied = match tokio::time::timeout_at(
        until,
        bounded(ctx, ctx.page.eval_main(&script(APPLY, &args))),
    )
    .await
    {
        Ok(value) => value?,
        Err(_) if Instant::now() >= ctx.deadline => return Err(PageError::Timeout),
        Err(_) => return Ok(unconfirmed()),
    };
    result.callback_ran = flag(&applied, "callbackRan");
    if !flag(&applied, "written") && several {
        return Ok(not_ours("so the token was not written"));
    }
    if !flag(&applied, "written") || (flag(&applied, "callbackDeclared") && !result.callback_ran) {
        return Ok(unconfirmed());
    }
    loop {
        let document = bounded(ctx, ctx.page.document()).await?;
        let evidence = bounded(ctx, ctx.page.eval_main(&script(TRANSITION, &applied))).await?;
        if bounded(ctx, ctx.page.document()).await? != document {
            return Err(PageError::Navigated);
        }
        if document != ctx.document {
            if !flag(&evidence, "ready") || !flag(&evidence, "captchaFree") {
                return Err(PageError::Navigated);
            }
        } else if !flag(&evidence, "transition") {
            if Instant::now() >= until {
                let retained =
                    checked(ctx, ctx.page.eval_main(&script(TOKEN_PRESENT, &args))).await?;
                if retained.as_bool() != Some(true) {
                    return Ok((
                        SolveStatus::Failed,
                        SolveReason::AcceptanceUnconfirmed,
                        "The applied token is no longer in the form; take a fresh snapshot and retry.".into(),
                    ));
                }
                return Ok((
                    SolveStatus::TokenApplied,
                    SolveReason::AwaitingSubmit,
                    super::token_applied_message(result.callback_ran),
                ));
            }
            pause(ctx, until).await?;
            continue;
        }
        return Ok((
            SolveStatus::Solved,
            SolveReason::TokenAccepted,
            "The page accepted the Turnstile token; continue.".into(),
        ));
    }
}

fn unconfirmed() -> Terminal {
    (
        SolveStatus::Failed,
        SolveReason::AcceptanceUnconfirmed,
        "The Turnstile token is in the form; submit it and check the page.".into(),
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
    (
        status,
        reason,
        format!(
            "Turnstile provider unavailable: {}; ask for human help.",
            error.message
        ),
    )
}

#[cfg(test)]
mod tests {
    use std::{
        collections::VecDeque,
        sync::{Arc, Mutex, MutexGuard},
    };

    use serde_json::{Value, json};
    use tokio::time::{Duration, Instant};
    use tokio_util::sync::CancellationToken;

    use super::*;
    use crate::{
        events::{CaptchaEventBus, EventLog},
        reservation::TabReservations,
        types::{
            CaptchaKind, ChallengeState, DocumentId, FrameRef, PageError, ProviderAnswer,
            ProviderError, ProviderErrorKind, ProviderName, Rect, SolveAnswer, SolveTask,
        },
    };

    struct State {
        polls: usize,
        tokens: Vec<String>,
        token_at: usize,
        poll_token: String,
        pass_on_click: bool,
        click_token: String,
        /// Turnstile's own API holds the page's token and says it has not expired.
        live: bool,
        rect: Option<Rect>,
        secondary_rect: Option<Rect>,
        /// An embedded form from another origin holds its own Turnstile, a frame inside its frame.
        embedded_widget: bool,
        selected_frame: bool,
        clicks: Vec<(f64, f64)>,
        navigated: bool,
        error: Option<PageError>,
        applied: Option<String>,
        applied_tokens: Vec<String>,
        written: bool,
        placeable: bool,
        token_retained: bool,
        callback_declared: bool,
        callback: bool,
        transition: bool,
        failed: bool,
        delay: Duration,
        delay_once: bool,
        delay_skip: usize,
    }

    impl Default for State {
        fn default() -> Self {
            Self {
                polls: 0,
                tokens: Vec::new(),
                token_at: usize::MAX,
                poll_token: "native-poll-token".into(),
                pass_on_click: false,
                click_token: "native-click-token".into(),
                live: false,
                rect: None,
                secondary_rect: None,
                embedded_widget: false,
                selected_frame: false,
                clicks: Vec::new(),
                navigated: false,
                error: None,
                applied: None,
                applied_tokens: Vec::new(),
                written: true,
                placeable: true,
                token_retained: true,
                callback_declared: true,
                callback: false,
                transition: false,
                failed: false,
                delay: Duration::ZERO,
                delay_once: false,
                delay_skip: 0,
            }
        }
    }

    fn extract_script_args(expression: &str) -> Option<Value> {
        let rest = expression.strip_prefix("(async () => { const args = ")?;
        serde_json::Deserializer::from_str(rest)
            .into_iter::<Value>()
            .next()?
            .ok()
    }

    #[derive(Default)]
    struct FakePage(Arc<Mutex<State>>);

    impl FakePage {
        fn state(&self) -> MutexGuard<'_, State> {
            self.0.lock().unwrap_or_else(|error| error.into_inner())
        }
    }

    impl CaptchaPage for FakePage {
        async fn eval_main(&self, expression: &str) -> Result<Value, PageError> {
            let delay = {
                let mut state = self.state();
                if state.delay_skip > 0 {
                    state.delay_skip -= 1;
                    Duration::ZERO
                } else {
                    let delay = state.delay;
                    if state.delay_once {
                        state.delay = Duration::ZERO;
                    }
                    delay
                }
            };
            tokio::time::sleep(delay).await;
            let mut state = self.state();
            if let Some(error) = &state.error {
                return Err(error.clone());
            }
            if expression.contains("turnstile:apply") {
                state.applied = Some(expression.into());
                if let Some(token) = extract_script_args(expression)
                    .and_then(|args| args.get("token").and_then(Value::as_str).map(str::to_owned))
                {
                    state.applied_tokens.push(token.clone());
                    if state.written {
                        state.tokens = vec![token];
                    }
                }
                return Ok(
                    json!({"written": state.written, "callbackRan": state.callback,
                    "callbackDeclared": state.callback_declared,
                    "transition": state.transition}),
                );
            }
            if expression.contains("turnstile:placeable") {
                return Ok(json!(state.placeable));
            }
            if expression.contains("turnstile:token-present") {
                return Ok(json!(state.token_retained));
            }
            if expression.contains("turnstile:verify") {
                return Ok(json!({"transition": state.transition}));
            }
            state.polls += 1;
            let mut tokens = state.tokens.clone();
            if state.polls >= state.token_at && !tokens.contains(&state.poll_token) {
                tokens.push(state.poll_token.clone());
            }
            if state.pass_on_click
                && !state.clicks.is_empty()
                && !tokens.contains(&state.click_token)
            {
                tokens.push(state.click_token.clone());
            }
            Ok(json!({
                "tokens": tokens,
                "sitekey": "fresh-key", "action": "fresh-action", "cdata": "fresh-data",
                "callback": if state.callback_declared { Some("onAccepted") } else { None }, "failed": state.failed,
                "live": state.live,
            }))
        }

        async fn frames(&self) -> Result<Vec<FrameRef>, PageError> {
            let mut frames = vec![FrameRef {
                frame_id: "fresh-frame".into(),
                url: "https://challenges.cloudflare.com/turnstile/widget".into(),
                rect: Some(Rect {
                    x: 50.0,
                    y: 60.0,
                    width: 300.0,
                    height: 65.0,
                }),
            }];
            if self.state().secondary_rect.is_some() {
                frames.push(FrameRef {
                    frame_id: "other-frame".into(),
                    url: "https://challenges.cloudflare.com/turnstile/other-widget".into(),
                    rect: None,
                });
            }
            if self.state().embedded_widget {
                let frame = |id: &str, url: &str| FrameRef {
                    frame_id: id.into(),
                    url: url.into(),
                    rect: None,
                };
                frames.insert(0, frame("top-frame", "https://shop.example.test/checkout"));
                frames.push(frame("form-frame", "https://forms.example.test/embed"));
                frames.push(frame(
                    "form-widget-frame",
                    "https://challenges.cloudflare.com/turnstile/form-widget",
                ));
            }
            Ok(frames)
        }

        async fn frame_parent_ids(
            &self,
        ) -> Result<std::collections::HashMap<String, String>, PageError> {
            Ok(if self.state().embedded_widget {
                [
                    ("fresh-frame", "top-frame"),
                    ("form-frame", "top-frame"),
                    ("form-widget-frame", "form-frame"),
                ]
                .into_iter()
                .map(|(frame, parent)| (frame.into(), parent.into()))
                .collect()
            } else {
                std::collections::HashMap::new()
            })
        }

        async fn eval_in_frame(&self, _: &FrameRef, _: &str) -> Result<Value, PageError> {
            Err(PageError::Browser("unexpected frame evaluation".into()))
        }

        async fn query_rect_in_frame(
            &self,
            frame: &FrameRef,
            selector: &str,
        ) -> Result<Option<Rect>, PageError> {
            assert_eq!(selector, "input[type=checkbox]");
            Ok(if frame.frame_id == "fresh-frame" {
                self.state().rect
            } else {
                self.state().secondary_rect
            })
        }

        async fn click_at(&self, x: f64, y: f64) -> Result<(), PageError> {
            self.state().clicks.push((x, y));
            Ok(())
        }

        async fn screenshot_clip(&self, _: Rect) -> Result<String, PageError> {
            Err(PageError::Browser("unexpected screenshot".into()))
        }

        async fn document(&self) -> Result<DocumentId, PageError> {
            let mut document = document();
            if self.state().navigated {
                document.loader_id = "next-document".into();
            }
            Ok(document)
        }
    }

    struct FakeBackend {
        answer: Result<ProviderAnswer, ProviderError>,
        answers: Mutex<VecDeque<Result<ProviderAnswer, ProviderError>>>,
        tasks: Mutex<Vec<SolveTask>>,
        called_at: Mutex<Vec<Instant>>,
        on_solve: Option<Arc<Mutex<State>>>,
        on_configured: Option<Arc<Mutex<State>>>,
        configured: Option<bool>,
    }

    impl FakeBackend {
        fn error(kind: ProviderErrorKind) -> Self {
            Self {
                answer: Err(ProviderError {
                    provider: Some(ProviderName::Capsolver),
                    kind,
                    message: "ERROR_KEY_DENIED_ACCESS; ERROR_ZERO_BALANCE".into(),
                    charged: kind == ProviderErrorKind::Unsolvable,
                }),
                answers: Mutex::default(),
                tasks: Mutex::default(),
                called_at: Mutex::default(),
                on_solve: None,
                on_configured: None,
                configured: None,
            }
        }

        fn token() -> Self {
            Self::token_from(ProviderName::Capsolver)
        }

        fn token_from(provider: ProviderName) -> Self {
            Self {
                answer: Ok(ProviderAnswer {
                    answer: SolveAnswer::Token("test-token'\\\"".into()),
                    provider,
                    task_id: Some("task".into()),
                    cost_usd: Some(0.001),
                }),
                answers: Mutex::default(),
                tasks: Mutex::default(),
                called_at: Mutex::default(),
                on_solve: None,
                on_configured: None,
                configured: None,
            }
        }

        fn tokens(values: &[&str]) -> Self {
            let backend = Self::token();
            let mut queue = backend
                .answers
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            for value in values {
                queue.push_back(Ok(ProviderAnswer {
                    answer: SolveAnswer::Token((*value).into()),
                    provider: ProviderName::Capsolver,
                    task_id: Some("task".into()),
                    cost_usd: Some(0.001),
                }));
            }
            drop(queue);
            backend
        }

        fn tasks(&self) -> MutexGuard<'_, Vec<SolveTask>> {
            self.tasks.lock().unwrap_or_else(|error| error.into_inner())
        }

        fn called_at(&self) -> MutexGuard<'_, Vec<Instant>> {
            self.called_at
                .lock()
                .unwrap_or_else(|error| error.into_inner())
        }
    }

    impl CaptchaBackend for FakeBackend {
        fn is_configured(&self) -> bool {
            if let Some(state) = &self.on_configured {
                state
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .token_at = 0;
            }
            self.configured.unwrap_or(!matches!(&self.answer, Err(error) if error.kind == ProviderErrorKind::NotConfigured))
        }

        async fn solve(
            &self,
            task: &SolveTask,
            _: Instant,
            _: &CancellationToken,
        ) -> Result<ProviderAnswer, ProviderError> {
            self.called_at().push(Instant::now());
            self.tasks().push(task.clone());
            if let Some(state) = &self.on_solve {
                state
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .navigated = true;
            }
            let queued = self
                .answers
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .pop_front();
            queued.unwrap_or_else(|| self.answer.clone())
        }
    }

    fn document() -> DocumentId {
        DocumentId {
            url: "https://fixture.test/form".into(),
            loader_id: "document".into(),
        }
    }

    fn challenge() -> Challenge {
        Challenge {
            kind: CaptchaKind::Turnstile,
            state: ChallengeState::Active,
            frame: None,
            challenge_frame: None,
            host_frame: None,
            sitekey: Some("stale-key".into()),
            invisible: false,
            enterprise: false,
            recaptcha_s: None,
            action: None,
            cdata: None,
            callback: None,
        }
    }

    async fn run(
        page: &FakePage,
        backend: &FakeBackend,
        cancel: &CancellationToken,
        budget: Duration,
    ) -> anyhow::Result<FlowResult> {
        run_with_method(page, backend, cancel, budget, None)
            .await
            .map(|(result, _)| result)
    }

    async fn run_with_method(
        page: &FakePage,
        backend: &FakeBackend,
        cancel: &CancellationToken,
        budget: Duration,
        forced_method: Option<super::super::config::ForcedMethod>,
    ) -> anyhow::Result<(FlowResult, Vec<super::super::types::CaptchaEvent>)> {
        run_on(
            &Arc::default(),
            page,
            backend,
            cancel,
            budget,
            forced_method,
        )
        .await
    }

    async fn run_on(
        reservations: &Arc<TabReservations>,
        page: &FakePage,
        backend: &FakeBackend,
        cancel: &CancellationToken,
        budget: Duration,
        forced_method: Option<super::super::config::ForcedMethod>,
    ) -> anyhow::Result<(FlowResult, Vec<super::super::types::CaptchaEvent>)> {
        let lease = reservations
            .try_reserve(42, "cap_test")
            .map_err(|_| anyhow::anyhow!("unexpected busy page"))?;
        let events = EventLog::new(CaptchaEventBus::new(), "cap_test".into(), 42);
        let mut challenge = challenge();
        if page.state().selected_frame {
            challenge.frame = Some(FrameRef {
                frame_id: "fresh-frame".into(),
                url: "https://challenges.cloudflare.com/turnstile/widget".into(),
                rect: None,
            });
        }
        let result = solve(
            &SolveCtx {
                page,
                backend,
                payments: &Default::default(),
                events: &events,
                lease: &lease,
                cancel,
                deadline: Instant::now() + budget,
                page_url: document().url,
                document: document(),
                user_agent: None,
                forced_method,
            },
            &challenge,
        )
        .await;
        Ok((result, events.events()))
    }

    async fn finish(page: &FakePage, backend: &FakeBackend) -> anyhow::Result<FlowResult> {
        run(
            page,
            backend,
            &CancellationToken::new(),
            Duration::from_secs(120),
        )
        .await
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_applied_tokens_await_submit_without_a_visible_transition()
    -> anyhow::Result<()> {
        for callback_declared in [false, true] {
            let page = FakePage::default();
            {
                let mut state = page.state();
                state.callback_declared = callback_declared;
                state.callback = callback_declared;
            }
            let result = finish(&page, &FakeBackend::token_from(ProviderName::TwoCaptcha)).await?;
            assert_eq!(serde_json::to_value(result.status)?, "token_applied");
            assert_eq!(result.provider, Some(ProviderName::TwoCaptcha));
            assert_eq!(serde_json::to_value(result.reason)?, "awaiting_submit");
            assert_eq!(result.method, SolveMethod::Token);
            assert_eq!(result.paid_tasks, 1);
            assert_eq!(result.callback_ran, callback_declared);
            assert!(result.message.contains(if callback_declared {
                "callback ran"
            } else {
                "no callback was declared"
            }));
            assert!(result.message.to_lowercase().contains("submit"));
            assert!(result.message.contains("solve_captcha"));
            assert!(!result.message.contains("test-token"));
        }
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_cleared_tokens_remain_unconfirmed() -> anyhow::Result<()> {
        let page = FakePage::default();
        {
            let mut state = page.state();
            state.callback = true;
            state.token_retained = false;
        }
        let result = finish(&page, &FakeBackend::token()).await?;
        assert_eq!(
            (result.status, result.reason),
            (SolveStatus::Failed, SolveReason::AcceptanceUnconfirmed)
        );
        assert!(!result.message.contains("Submit"));
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_tokens_without_response_fields_remain_unconfirmed() -> anyhow::Result<()> {
        let page = FakePage::default();
        {
            let mut state = page.state();
            state.written = false;
            state.callback = true;
            state.transition = true;
        }
        let result = finish(&page, &FakeBackend::token()).await?;
        assert_eq!(
            (result.status, result.reason),
            (SolveStatus::Failed, SolveReason::AcceptanceUnconfirmed)
        );
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_forced_tokens_skip_turnstile_waits_and_clicks() -> anyhow::Result<()> {
        for token_at in [3, usize::MAX] {
            let page = FakePage::default();
            {
                let mut state = page.state();
                state.token_at = token_at;
                state.pass_on_click = true;
                state.rect = Some(Rect {
                    x: 20.,
                    y: 20.,
                    width: 24.,
                    height: 24.,
                });
                state.callback = true;
                state.transition = true;
            }
            let backend = FakeBackend::token();
            let started = Instant::now();
            let (result, events) = run_with_method(
                &page,
                &backend,
                &CancellationToken::new(),
                Duration::from_secs(120),
                Some(super::super::config::ForcedMethod::Token),
            )
            .await?;
            assert_eq!(
                (result.status, result.method, result.reason),
                (
                    SolveStatus::Solved,
                    SolveMethod::Token,
                    SolveReason::TokenAccepted
                )
            );
            assert_eq!(
                result.attempts,
                Attempts {
                    token: 1,
                    ..Default::default()
                }
            );
            assert_eq!(result.paid_tasks, 1);
            assert!(matches!(
                backend.tasks().as_slice(),
                [SolveTask::TurnstileToken(_)]
            ));
            assert!(page.state().clicks.is_empty());
            assert!(page.state().applied.is_some());
            assert_eq!(started.elapsed(), Duration::ZERO);
            assert_eq!(events.len(), 1);
            assert_eq!(events[0].data["method"], "token");
        }
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_forced_turnstile_tokens_still_require_acceptance() -> anyhow::Result<()> {
        let page = FakePage::default();
        let (result, _) = run_with_method(
            &page,
            &FakeBackend::token(),
            &CancellationToken::new(),
            Duration::from_secs(120),
            Some(super::super::config::ForcedMethod::Token),
        )
        .await?;
        assert_eq!(
            (result.status, result.method, result.reason),
            (
                SolveStatus::Failed,
                SolveMethod::Token,
                SolveReason::AcceptanceUnconfirmed
            )
        );
        assert!(page.state().clicks.is_empty());
        assert!(page.state().applied.is_some());
        Ok(())
    }

    async fn script_context() -> browseros_mcp::framework::ToolCtx {
        use browseros_mcp::framework::{BrowserToolOptions, ToolCtx};
        #[derive(Default)]
        struct NoBrowser {
            targeted: browseros_cdp::TargetedEvents,
        }
        impl browseros_core::CdpConnection for NoBrowser {
            fn send<'a>(
                &'a self,
                _: &'a str,
                _: Value,
                _: Option<&'a browseros_core::SessionId>,
            ) -> futures_util::future::BoxFuture<'a, Result<Value, browseros_cdp::CdpError>>
            {
                Box::pin(async { Err(browseros_cdp::CdpError::NotConnected) })
            }
            fn send_raw_json<'a>(
                &'a self,
                _: &'a str,
                _: &'a str,
                _: Option<&'a browseros_core::SessionId>,
            ) -> futures_util::future::BoxFuture<'a, Result<String, browseros_cdp::CdpError>>
            {
                Box::pin(async { Err(browseros_cdp::CdpError::NotConnected) })
            }
            fn events(
                &self,
            ) -> tokio::sync::broadcast::Receiver<std::sync::Arc<browseros_cdp::CdpEvent>>
            {
                tokio::sync::broadcast::channel(1).1
            }
            fn events_targeted(
                &self,
                method: &str,
            ) -> tokio::sync::mpsc::UnboundedReceiver<browseros_cdp::CdpEvent> {
                self.targeted.subscribe(method)
            }
            fn is_connected(&self) -> bool {
                true
            }
            fn connection_epoch(&self) -> u64 {
                1
            }
        }
        let browser = browseros_core::Browser::new(Arc::new(NoBrowser::default()));
        ToolCtx::new(BrowserToolOptions {
            browser: browser.view().await,
            target: None,
            defaults: Default::default(),
            cancel: CancellationToken::new(),
            output_files: browseros_mcp::output_file::create_browser_output_file_access(),
            inner_call_hook: None,
            preloaded_helpers: vec![],
        })
    }

    #[tokio::test]
    async fn tests_that_apply_distinguishes_absent_missing_throwing_and_render_callbacks()
    -> anyhow::Result<()> {
        use browseros_mcp::framework::execute_tool;
        let ctx = script_context().await;
        for (mode, declared, ran, written) in [
            ("absent", false, false, true),
            ("missing", true, false, true),
            ("throws", true, false, true),
            ("rejects", true, false, true),
            ("named", true, true, true),
            ("render", true, true, true),
            ("explicit", false, false, true),
            ("gone", false, false, false),
            // The page's one field sits in a container under another sitekey.
            ("foreign", false, false, false),
        ] {
            let code = format!(
                r#"
                const mode = {};
                class Event {{}}
                const other = {{getAttribute:name=>name==='data-sitekey'?'other-key':null,querySelectorAll:()=>[input]}};
                const input = {{value:'',dispatchEvent(){{}},closest:()=>mode==='foreign'?other:null}};
                const widget = {{
                    tagName:'DIV',parentElement:null,parentNode:{{children:[]}},isConnected:true,
                    getBoundingClientRect:()=>({{width:300,height:65}}),
                    getAttribute:name=>name==='data-callback'&&['missing','throws','rejects','named'].includes(mode)?'accepted':null,
                    querySelectorAll:()=>[input]
                }};
                widget.parentNode.children=[widget];
                const document = {{querySelectorAll:s=>s==='.cf-turnstile'?(mode==='foreign'?[other]:['gone','explicit'].includes(mode)?[]:[widget]):(mode==='gone'?[]:[input]),querySelector:()=>null}};
                const getComputedStyle=()=>({{visibility:'visible'}});
                const window = {{turnstile:mode==='render'?{{record:{{sitekey:'test-key',callback(){{}}}}}}:{{}}}};
                if(mode==='named')window.accepted=()=>{{}};
                if(mode==='throws')window.accepted=()=>{{throw new Error('callback failed')}};
                if(mode==='rejects')window.accepted=async()=>{{throw new Error('callback failed')}};
                return await {};
            "#,
                json!(mode),
                script(APPLY, &json!({"sitekey":"test-key","token":"test-token"}))
            );
            let result = execute_tool(
                &browseros_mcp::tools::run::definition(),
                json!({"code":code}),
                &ctx,
            )
            .await
            .map_err(|error| anyhow::anyhow!("{error}"))?;
            assert!(!result.is_error, "{mode}: {:?}", result.structured_content);
            let output = result
                .structured_content
                .ok_or_else(|| anyhow::anyhow!("missing script result"))?;
            assert_eq!(output["ok"], true, "{mode}: {output}");
            assert_eq!(output["value"]["callbackDeclared"], declared, "{mode}");
            assert_eq!(output["value"]["callbackRan"], ran, "{mode}");
            assert_eq!(output["value"]["written"], written, "{mode}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_retained_tokens_must_match_the_applied_value() -> anyhow::Result<()> {
        use browseros_mcp::framework::execute_tool;
        let ctx = script_context().await;
        for (values, retained) in [
            (vec!["test-token"], true),
            (vec![""], false),
            (vec!["replaced-token"], false),
            (vec![], false),
        ] {
            let code = format!(
                "const inputs = {}.map(value=>({{value}})); const document = {{querySelectorAll:s=>s==='.cf-turnstile'?[]:inputs}}; return await {};",
                json!(values),
                script(
                    TOKEN_PRESENT,
                    &json!({"sitekey":"test-key","token":"test-token"})
                ),
            );
            let result = execute_tool(
                &browseros_mcp::tools::run::definition(),
                json!({"code":code}),
                &ctx,
            )
            .await
            .map_err(|error| anyhow::anyhow!("{error}"))?;
            assert!(!result.is_error);
            let output = result
                .structured_content
                .ok_or_else(|| anyhow::anyhow!("missing script result"))?;
            assert_eq!(output["ok"], true);
            assert_eq!(output["value"], retained);
        }
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_a_second_turnstile_frame_keeps_the_token_out_of_a_field_nothing_names_ours()
    -> anyhow::Result<()> {
        use browseros_mcp::framework::execute_tool;
        let ctx = script_context().await;
        // Ours sits in a shadow root the page can't query; the field it finds is the other widget's
        // ("lone": in a container with no sitekey, "bare": in none) unless a container names ours.
        for (shape, frames, written) in [
            ("lone", 1, true),
            ("lone", 2, false),
            ("bare", 1, true),
            ("bare", 2, false),
            ("named", 2, true),
        ] {
            let args = json!({"sitekey":"test-key","token":"test-token","frames":frames});
            let code = format!(
                r#"
                const shape = {};
                class Event {{}}
                const input = {{value:'',dispatchEvent(){{}},closest:()=>shape==='bare'?null:box}};
                const box = {{
                    tagName:'DIV',parentElement:null,parentNode:{{children:[]}},isConnected:true,
                    getBoundingClientRect:()=>({{width:300,height:65}}),
                    getAttribute:name=>name==='data-sitekey'&&shape==='named'?'test-key':name==='data-callback'?'theirs':null,
                    querySelectorAll:()=>[input]
                }};
                box.parentNode.children=[box];
                const document = {{querySelectorAll:s=>s==='.cf-turnstile'?(shape==='bare'?[]:[box]):[input],querySelector:()=>null}};
                const getComputedStyle=()=>({{visibility:'visible'}});
                let called = false;
                const window = {{turnstile:{{}},theirs:()=>{{called=true}}}};
                const applied = await {};
                const present = await {};
                return {{written:applied.written, holds:input.value==='test-token', present,
                    called:called&&shape!=='named'}};
            "#,
                json!(shape),
                script(APPLY, &args),
                script(TOKEN_PRESENT, &args),
            );
            let result = execute_tool(
                &browseros_mcp::tools::run::definition(),
                json!({"code":code}),
                &ctx,
            )
            .await
            .map_err(|error| anyhow::anyhow!("{error}"))?;
            assert!(!result.is_error, "{shape}: {:?}", result.structured_content);
            let output = result
                .structured_content
                .ok_or_else(|| anyhow::anyhow!("missing script result"))?;
            assert_eq!(output["ok"], true, "{shape}/{frames}: {output}");
            let value = &output["value"];
            assert_eq!(value["written"], written, "{shape}/{frames}: {value}");
            assert_eq!(value["holds"], written, "{shape}/{frames}: {value}");
            assert_eq!(value["present"], written, "{shape}/{frames}: {value}");
            assert_eq!(
                value["called"],
                written && shape == "lone",
                "{shape}/{frames}: {value}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_a_second_turnstile_frame_finds_ours_by_its_frames_widget_id()
    -> anyhow::Result<()> {
        use browseros_mcp::framework::execute_tool;
        let ctx = script_context().await;
        // Ours is the visible one, in a container with no sitekey; the other sits in a shadow root.
        // The ids in the frame URLs naming our sitekey name our field ("hidden": ours is the shadow
        // root's, so the page can't reach it and nothing is written). A same-sitekey twin in a
        // shadow root leaves ours the one reachable field; two reachable twins ("twins") are refused.
        for (shape, ids, written) in [
            ("visible", vec!["w1"], true),
            ("visible", vec![], false),
            ("hidden", vec!["w1"], false),
            ("visible", vec!["w1", "w2"], true),
            ("twins", vec!["w1", "w2"], false),
        ] {
            let id = &ids;
            let args =
                json!({"sitekey":"test-key","token":"test-token","frames":2,"widgetIds":ids});
            let code = format!(
                r#"
                const shape = {};
                class Event {{}}
                const mine = {{value:'',dispatchEvent(){{}},closest:()=>box}};
                const theirs = {{value:'',dispatchEvent(){{}},closest:()=>null}};
                const box = {{
                    tagName:'DIV',parentElement:null,parentNode:{{children:[]}},isConnected:true,
                    getBoundingClientRect:()=>({{width:300,height:65}}),
                    getAttribute:()=>null,
                    querySelectorAll:()=>[mine]
                }};
                box.parentNode.children=[box];
                const document = {{
                    querySelectorAll:s=>s==='.cf-turnstile'?(shape==='visible'?[box]:[]):(shape==='twins'?[mine,theirs]:[shape==='visible'?mine:theirs]),
                    querySelector:()=>null,
                    getElementById:id=>shape!=='hidden'&&id==='cf-chl-widget-w1_response'?mine
                        :shape==='twins'&&id==='cf-chl-widget-w2_response'?theirs:null
                }};
                const getComputedStyle=()=>({{visibility:'visible'}});
                const window = {{turnstile:{{}}}};
                const placeable = await {};
                const applied = await {};
                return {{placeable, written:applied.written, mine:mine.value==='test-token', theirs:theirs.value}};
            "#,
                json!(shape),
                script(PLACEABLE, &args),
                script(APPLY, &args),
            );
            let result = execute_tool(
                &browseros_mcp::tools::run::definition(),
                json!({"code":code}),
                &ctx,
            )
            .await
            .map_err(|error| anyhow::anyhow!("{error}"))?;
            assert!(!result.is_error, "{shape}: {:?}", result.structured_content);
            let output = result
                .structured_content
                .ok_or_else(|| anyhow::anyhow!("missing script result"))?;
            assert_eq!(output["ok"], true, "{shape}/{id:?}: {output}");
            let value = &output["value"];
            assert_eq!(value["placeable"], written, "{shape}/{id:?}: {value}");
            assert_eq!(value["written"], written, "{shape}/{id:?}: {value}");
            assert_eq!(value["mine"], written, "{shape}/{id:?}: {value}");
            assert_eq!(value["theirs"], "", "{shape}/{id:?}: {value}");
        }
        Ok(())
    }

    #[test]
    fn tests_that_our_widget_ids_come_from_the_frames_naming_our_sitekey() {
        let frame = |url: &str| FrameRef {
            frame_id: url.into(),
            url: url.into(),
            rect: None,
        };
        let url = |id: &str, key: &str| {
            format!(
                "https://challenges.cloudflare.com/cdn-cgi/challenge-platform/h/b/turnstile/f/ov2/av0/rch/{id}/{key}/auto/fbE/new/normal?lang=auto"
            )
        };
        let ours = frame(&url("w1", "0x4AAAAAAA"));
        let theirs = frame(&url("w2", "0x4BBBBBBB"));
        let twin = frame(&url("w3", "0x4AAAAAAA"));
        let bare = frame("https://challenges.cloudflare.com/turnstile/widget");
        for (frames, ids) in [
            (vec![ours.clone(), theirs.clone()], json!(["w1"])),
            (vec![theirs.clone(), bare.clone()], json!([])),
            (vec![ours, theirs, twin], json!(["w1", "w3"])),
        ] {
            let marks = frame_marks(Some(&frames), "0x4AAAAAAA");
            assert_eq!(marks["frames"], frames.len(), "{frames:?}");
            assert_eq!(marks["widgetIds"], ids, "{frames:?}");
        }
        assert_eq!(frame_marks(None, "0x4AAAAAAA")["frames"], Value::Null);
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_a_second_turnstile_with_no_field_of_ours_never_pays() -> anyhow::Result<()>
    {
        let page = FakePage::default();
        {
            let mut state = page.state();
            state.secondary_rect = Some(Rect {
                x: 50.0,
                y: 200.0,
                width: 300.0,
                height: 65.0,
            });
            state.placeable = false;
        }
        let backend = FakeBackend::token();
        let result = finish(&page, &backend).await?;
        assert_eq!(
            (result.status, result.reason),
            (SolveStatus::Failed, SolveReason::NoResponseField)
        );
        assert!(backend.tasks().is_empty());
        assert_eq!(result.paid_tasks, 0);
        assert!(page.state().applied_tokens.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_widget_errors_require_error_attributes() -> anyhow::Result<()> {
        use browseros_mcp::framework::execute_tool;
        let ctx = script_context().await;
        for key in ["2x00000000000000000000AB", "ordinary-public-key"] {
            for error in [None, Some("data-error-code"), Some("aria-invalid")] {
                let code = format!(
                    "const key={}; const error={}; const widget={{getAttribute:name=>name==='data-sitekey'?key:null,querySelector:selector=>error&&selector.includes('['+error)?{{}}:null}}; const document={{querySelectorAll:selector=>selector==='.cf-turnstile'?[widget]:[]}}; const window={{}}; return await {};",
                    json!(key),
                    json!(error),
                    script(READ, &json!({"sitekey":key})),
                );
                let result = execute_tool(
                    &browseros_mcp::tools::run::definition(),
                    json!({"code":code}),
                    &ctx,
                )
                .await
                .map_err(|error| anyhow::anyhow!("{error}"))?;
                assert!(!result.is_error, "{:?}", result.structured_content);
                let output = result
                    .structured_content
                    .ok_or_else(|| anyhow::anyhow!("missing script result"))?;
                assert_eq!(output["ok"], true);
                assert_eq!(
                    output["value"]["failed"],
                    error.is_some(),
                    "{key}: {error:?}"
                );
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_a_lone_container_is_the_challenges_only_under_its_sitekey()
    -> anyhow::Result<()> {
        use browseros_mcp::framework::execute_tool;
        let ctx = script_context().await;
        // The challenge's sitekey, the lone container's, and the sitekey READ reports.
        for (challenge, container, read) in [
            // An unknown challenge sitekey is read from the page's one container.
            (None, Some("page-key"), "page-key"),
            (Some("own-key"), Some("own-key"), "own-key"),
            (Some("own-key"), None, "own-key"),
            // The container belongs to another widget, so the challenge keeps its own sitekey.
            (Some("own-key"), Some("other-key"), "own-key"),
        ] {
            let code = format!(
                "const key={}; const widget={{getAttribute:name=>name==='data-sitekey'?key:null,querySelector:()=>null}}; const document={{querySelectorAll:selector=>selector==='.cf-turnstile'?[widget]:[]}}; const window={{}}; return await {};",
                json!(container),
                script(READ, &json!({"sitekey": challenge})),
            );
            let result = execute_tool(
                &browseros_mcp::tools::run::definition(),
                json!({"code":code}),
                &ctx,
            )
            .await
            .map_err(|error| anyhow::anyhow!("{error}"))?;
            assert!(!result.is_error, "{:?}", result.structured_content);
            let output = result
                .structured_content
                .ok_or_else(|| anyhow::anyhow!("missing script result"))?;
            assert_eq!(
                output["value"]["sitekey"], read,
                "{challenge:?} {container:?}"
            );
        }
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_auto_pass_avoids_clicks_and_payment() -> anyhow::Result<()> {
        let page = FakePage::default();
        page.state().token_at = 3;
        let backend = FakeBackend::token();
        let result = finish(&page, &backend).await?;
        assert_eq!(
            (result.status, result.method, result.reason),
            (
                SolveStatus::Solved,
                SolveMethod::AutoPass,
                SolveReason::AutoPassed
            )
        );
        assert!(page.state().clicks.is_empty());
        assert!(backend.tasks().is_empty());
        assert_eq!(result.paid_tasks, 0);
        assert_eq!(result.provider, None);
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_click_uses_the_measured_viewport_checkbox() -> anyhow::Result<()> {
        let page = FakePage::default();
        {
            let mut state = page.state();
            state.rect = Some(Rect {
                x: 130.0,
                y: 220.0,
                width: 24.0,
                height: 24.0,
            });
            state.pass_on_click = true;
        }
        let backend = FakeBackend::token();
        let result = finish(&page, &backend).await?;
        assert_eq!(
            (result.status, result.method, result.reason),
            (
                SolveStatus::Solved,
                SolveMethod::Checkbox,
                SolveReason::CheckboxPassed
            )
        );
        let state = page.state();
        assert_eq!(state.clicks.len(), 1);
        let (x, y) = state.clicks[0];
        assert!((x - 142.0).abs() <= 2.0 && (y - 232.0).abs() <= 2.0);
        assert_eq!(result.attempts.checkbox, 1);
        assert!(backend.tasks().is_empty());
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_a_loading_widget_does_not_click_another_widget() -> anyhow::Result<()> {
        let page = FakePage::default();
        {
            let mut state = page.state();
            state.selected_frame = true;
            state.secondary_rect = Some(Rect {
                x: 500.0,
                y: 500.0,
                width: 24.0,
                height: 24.0,
            });
            state.pass_on_click = true;
        }
        let result = finish(&page, &FakeBackend::error(ProviderErrorKind::NotConfigured)).await?;
        assert_eq!(
            (result.status, result.reason),
            (SolveStatus::NeedsHuman, SolveReason::NoProvider)
        );
        assert!(page.state().clicks.is_empty());
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_token_status_distinguishes_application_from_acceptance()
    -> anyhow::Result<()> {
        for (callback, transition, status, reason) in [
            (true, true, SolveStatus::Solved, SolveReason::TokenAccepted),
            (
                true,
                false,
                SolveStatus::TokenApplied,
                SolveReason::AwaitingSubmit,
            ),
            (
                false,
                true,
                SolveStatus::Failed,
                SolveReason::AcceptanceUnconfirmed,
            ),
            (
                false,
                false,
                SolveStatus::Failed,
                SolveReason::AcceptanceUnconfirmed,
            ),
        ] {
            let page = FakePage::default();
            {
                let mut state = page.state();
                state.callback = callback;
                state.transition = transition;
            }
            let backend = FakeBackend::token();
            let result = finish(&page, &backend).await?;
            assert_eq!(result.status, status);
            assert_eq!(result.reason, reason);
            assert_eq!(result.method, SolveMethod::Token);
            assert_eq!(result.paid_tasks, 1);
            assert_eq!(result.cost_usd, 0.001);
            assert_eq!(result.provider, Some(ProviderName::Capsolver));
            assert_eq!(result.attempts.token, 1);
            let tasks = backend.tasks();
            assert!(matches!(&tasks[..], [SolveTask::TurnstileToken(params)]
                if params.website_url == document().url && params.website_key == "fresh-key"
                    && params.action.as_deref() == Some("fresh-action") && params.cdata.as_deref() == Some("fresh-data")));
            assert!(page.state().applied.is_some());
            assert!(!result.message.contains("test-token"));
            if status != SolveStatus::Solved {
                assert!(result.message.to_lowercase().contains("submit"));
            }
        }
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_provider_failures_have_the_contract_reasons() -> anyhow::Result<()> {
        for (kind, reason) in [
            (ProviderErrorKind::NotConfigured, SolveReason::NoProvider),
            (ProviderErrorKind::Auth, SolveReason::ProviderUnavailable),
            (
                ProviderErrorKind::NoBalance,
                SolveReason::ProviderUnavailable,
            ),
            (
                ProviderErrorKind::Unsupported,
                SolveReason::ProviderUnavailable,
            ),
            (
                ProviderErrorKind::SpendLimit,
                SolveReason::SpendLimitReached,
            ),
            (ProviderErrorKind::Unsolvable, SolveReason::ProviderError),
            (ProviderErrorKind::Timeout, SolveReason::ProviderError),
            (ProviderErrorKind::BadRequest, SolveReason::ProviderError),
            (ProviderErrorKind::RateLimited, SolveReason::ProviderError),
            (ProviderErrorKind::Transport, SolveReason::ProviderError),
            (ProviderErrorKind::Uncertain, SolveReason::ProviderError),
        ] {
            let result = finish(&FakePage::default(), &FakeBackend::error(kind)).await?;
            assert_eq!(result.status, SolveStatus::NeedsHuman);
            assert_eq!(result.reason, reason);
            assert_eq!(
                result.provider,
                (kind == ProviderErrorKind::Unsolvable).then_some(ProviderName::Capsolver)
            );
            if kind == ProviderErrorKind::Auth {
                assert!(result.message.contains("ERROR_KEY_DENIED_ACCESS"));
            }
        }
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_visibly_failed_widget_needs_human() -> anyhow::Result<()> {
        let page = FakePage::default();
        page.state().failed = true;
        let result = finish(&page, &FakeBackend::error(ProviderErrorKind::NotConfigured)).await?;
        assert_eq!(
            (result.status, result.reason),
            (SolveStatus::NeedsHuman, SolveReason::ChallengeNotPassed)
        );
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_a_backend_not_configured_error_returns_no_provider() -> anyhow::Result<()> {
        let page = FakePage::default();
        page.state().failed = true;
        let mut backend = FakeBackend::error(ProviderErrorKind::NotConfigured);
        backend.configured = Some(true);
        let result = finish(&page, &backend).await?;
        assert_eq!(
            (result.status, result.reason),
            (SolveStatus::NeedsHuman, SolveReason::NoProvider)
        );
        assert_eq!(result.paid_tasks, 0);
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_navigation_and_cancel_prevent_payment() -> anyhow::Result<()> {
        let page = FakePage::default();
        page.state().navigated = true;
        let backend = FakeBackend::token();
        let result = finish(&page, &backend).await?;
        assert_eq!(
            (result.status, result.reason),
            (SolveStatus::Cancelled, SolveReason::Navigated)
        );
        page.state().navigated = false;
        let cancel = CancellationToken::new();
        cancel.cancel();
        let result = run(&page, &backend, &cancel, Duration::from_secs(120)).await?;
        assert_eq!(
            (result.status, result.reason),
            (SolveStatus::Cancelled, SolveReason::CallerCancelled)
        );
        assert!(backend.tasks().is_empty());
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_the_deadline_bounds_polling() -> anyhow::Result<()> {
        let page = FakePage::default();
        let backend = FakeBackend::token();
        let start = Instant::now();
        let result = run(
            &page,
            &backend,
            &CancellationToken::new(),
            Duration::from_millis(700),
        )
        .await?;
        assert_eq!(
            (result.status, result.reason),
            (SolveStatus::Failed, SolveReason::DeadlineExceeded)
        );
        assert!(start.elapsed() <= Duration::from_millis(700));
        assert!(backend.tasks().is_empty());
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_a_stalled_auto_pass_read_obeys_the_eight_second_budget()
    -> anyhow::Result<()> {
        let page = FakePage::default();
        {
            let mut state = page.state();
            // Let the entry prior-token snapshot finish, then stall the first auto-pass read.
            state.delay_skip = 1;
            state.delay = Duration::from_secs(60);
            state.delay_once = true;
        }
        let backend = FakeBackend::error(ProviderErrorKind::NotConfigured);
        let start = Instant::now();
        let result = finish(&page, &backend).await?;
        assert_eq!(
            (result.status, result.reason),
            (SolveStatus::NeedsHuman, SolveReason::NoProvider)
        );
        assert!(start.elapsed() <= Duration::from_secs(14));
        assert!(backend.tasks().is_empty());
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_nonzero_page_latency_continues_after_each_free_phase() -> anyhow::Result<()>
    {
        for (interactive, pass_on_click) in [(false, false), (true, false), (true, true)] {
            let page = FakePage::default();
            {
                let mut state = page.state();
                state.delay = Duration::from_millis(130);
                state.pass_on_click = pass_on_click;
                if interactive {
                    state.rect = Some(Rect {
                        x: 100.0,
                        y: 100.0,
                        width: 24.0,
                        height: 24.0,
                    });
                }
            }
            let result =
                finish(&page, &FakeBackend::error(ProviderErrorKind::NotConfigured)).await?;
            assert_eq!(
                (result.status, result.reason),
                if pass_on_click {
                    (SolveStatus::Solved, SolveReason::CheckboxPassed)
                } else {
                    (SolveStatus::NeedsHuman, SolveReason::NoProvider)
                }
            );
        }
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_inflight_browser_operations_obey_cancel_and_deadline() -> anyhow::Result<()>
    {
        let page = FakePage::default();
        page.state().delay = Duration::from_secs(60);
        let backend = FakeBackend::token();
        let cancel = CancellationToken::new();
        let (result, ()) = tokio::join!(
            run(&page, &backend, &cancel, Duration::from_secs(10)),
            async {
                tokio::time::sleep(Duration::from_millis(300)).await;
                cancel.cancel();
            }
        );
        assert_eq!(result?.reason, SolveReason::CallerCancelled);
        let result = run(
            &page,
            &backend,
            &CancellationToken::new(),
            Duration::from_millis(500),
        )
        .await?;
        assert_eq!(result.reason, SolveReason::DeadlineExceeded);
        assert!(backend.tasks().is_empty());
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_clicks_are_bounded_and_page_failures_are_reported() -> anyhow::Result<()> {
        let page = FakePage::default();
        page.state().rect = Some(Rect {
            x: 1.0,
            y: 2.0,
            width: 24.0,
            height: 24.0,
        });
        let result = finish(&page, &FakeBackend::error(ProviderErrorKind::NotConfigured)).await?;
        assert_eq!(result.status, SolveStatus::NeedsHuman);
        assert!((1..=2).contains(&result.attempts.checkbox));
        assert_eq!(page.state().clicks.len(), result.attempts.checkbox as usize);
        for (error, status, reason) in [
            (
                PageError::Closed,
                SolveStatus::Cancelled,
                SolveReason::TabClosed,
            ),
            (
                PageError::Browser("gone".into()),
                SolveStatus::Failed,
                SolveReason::BrowserError,
            ),
        ] {
            page.state().error = Some(error);
            let result = finish(&page, &FakeBackend::token()).await?;
            assert_eq!((result.status, result.reason), (status, reason));
        }
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_a_late_auto_pass_never_creates_a_paid_task() -> anyhow::Result<()> {
        let page = FakePage::default();
        let backend = FakeBackend::token();
        let start = Instant::now();
        let (result, ()) = tokio::join!(finish(&page, &backend), async {
            tokio::time::sleep(Duration::from_secs(9)).await;
            page.state().token_at = 0;
        });
        let result = result?;
        assert_eq!(result.status, SolveStatus::Solved);
        assert!(backend.tasks().is_empty());
        assert!(start.elapsed() >= Duration::from_secs(9));
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_token_is_rechecked_immediately_before_payment() -> anyhow::Result<()> {
        let page = FakePage::default();
        let mut backend = FakeBackend::token();
        backend.on_configured = Some(Arc::clone(&page.0));
        let result = finish(&page, &backend).await?;
        assert_eq!(result.status, SolveStatus::Solved);
        assert!(backend.tasks().is_empty());
        assert_eq!(result.paid_tasks, 0);
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_provider_answers_cannot_be_applied_after_navigation() -> anyhow::Result<()>
    {
        let page = FakePage::default();
        let mut backend = FakeBackend::token();
        backend.on_solve = Some(Arc::clone(&page.0));
        let result = finish(&page, &backend).await?;
        assert_eq!(
            (result.status, result.reason),
            (SolveStatus::Cancelled, SolveReason::Navigated)
        );
        assert_eq!(result.paid_tasks, 1);
        assert!(page.state().applied.is_none());
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_wrong_or_empty_provider_answers_are_rejected() -> anyhow::Result<()> {
        for answer in [
            SolveAnswer::Token(String::new()),
            SolveAnswer::Tiles(vec![0]),
        ] {
            let page = FakePage::default();
            let mut backend = FakeBackend::token();
            if let Ok(result) = &mut backend.answer {
                result.answer = answer;
            }
            let result = finish(&page, &backend).await?;
            assert_eq!(
                (result.status, result.reason),
                (SolveStatus::NeedsHuman, SolveReason::ProviderError)
            );
            assert_eq!(result.paid_tasks, 1);
            assert!(page.state().applied.is_none());
        }
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_read_script_collects_trimmed_deduplicated_token_values()
    -> anyhow::Result<()> {
        use browseros_mcp::framework::execute_tool;
        let ctx = script_context().await;
        for (input_values, api_mode, expected) in [
            (vec![], "missing", vec![]),
            (vec!["", "   "], "empty", vec![]),
            (
                vec!["  stale-a  ", "stale-a", "", "stale-b"],
                "same",
                vec!["stale-a", "stale-b"],
            ),
            (
                vec!["stale-dom"],
                "distinct",
                vec!["stale-dom", "stale-api"],
            ),
            (vec!["stale-dom"], "throws", vec!["stale-dom"]),
            (vec!["stale-dom"], "non-string", vec!["stale-dom"]),
        ] {
            let code = format!(
                r#"
                const inputs = {}.map(value => ({{ value }}));
                const apiMode = {};
                const document = {{
                    querySelectorAll: selector => selector === 'input[name="cf-turnstile-response"]' ? inputs : [],
                }};
                const window = apiMode === 'missing' ? {{}} : {{
                    turnstile: {{
                        getResponse() {{
                            if (apiMode === 'throws') throw new Error('boom');
                            if (apiMode === 'empty') return '   ';
                            if (apiMode === 'same') return ' stale-a ';
                            if (apiMode === 'distinct') return '  stale-api  ';
                            if (apiMode === 'non-string') return 42;
                            return undefined;
                        }},
                    }},
                }};
                return await {};
                "#,
                json!(input_values),
                json!(api_mode),
                script(READ, &json!({"sitekey": "test-key"})),
            );
            let result = execute_tool(
                &browseros_mcp::tools::run::definition(),
                json!({"code": code}),
                &ctx,
            )
            .await
            .map_err(|error| anyhow::anyhow!("{error}"))?;
            assert!(
                !result.is_error,
                "{api_mode}: {:?}",
                result.structured_content
            );
            let output = result
                .structured_content
                .ok_or_else(|| anyhow::anyhow!("missing script result"))?;
            assert_eq!(output["ok"], true, "{api_mode}: {output}");
            assert_eq!(output["value"]["tokens"], json!(expected), "{api_mode}");
        }
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_a_widget_that_passed_before_the_call_passes_at_once_unpaid()
    -> anyhow::Result<()> {
        let page = FakePage::default();
        {
            let mut state = page.state();
            state.tokens = vec!["own-token".into()];
            state.live = true;
        }
        let backend = FakeBackend::tokens(&["minted-fresh-token"]);
        let started = Instant::now();
        let (result, _) = run_with_method(
            &page,
            &backend,
            &CancellationToken::new(),
            Duration::from_secs(120),
            None,
        )
        .await?;
        assert_eq!(
            (result.status, result.method, result.reason),
            (
                SolveStatus::Solved,
                SolveMethod::AutoPass,
                SolveReason::AutoPassed
            )
        );
        assert!(started.elapsed() < Duration::from_secs(1), "no added wait");
        assert!(backend.tasks().is_empty());
        assert_eq!(result.paid_tasks, 0);
        assert!(page.state().applied_tokens.is_empty());
        assert!(page.state().clicks.is_empty());
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_a_passed_token_beside_a_second_widget_is_never_taken_as_the_challenges()
    -> anyhow::Result<()> {
        // getResponse() answers for the widget rendered last, which the page alone can't name
        // (no field, a custom field, a shadow root): the browser's frames show two widgets.
        let page = FakePage::default();
        {
            let mut state = page.state();
            state.tokens = vec!["other-widget-token".into()];
            state.live = true;
            state.secondary_rect = Some(Rect {
                x: 50.0,
                y: 200.0,
                width: 300.0,
                height: 65.0,
            });
        }
        let backend = FakeBackend::tokens(&["minted-fresh-token"]);
        let (result, _) = run_with_method(
            &page,
            &backend,
            &CancellationToken::new(),
            Duration::from_secs(120),
            None,
        )
        .await?;
        assert_ne!(result.method, SolveMethod::AutoPass);
        assert_eq!(backend.tasks().len(), 1);
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_a_widget_inside_an_embedded_frame_never_costs_the_pages_passed_widget()
    -> anyhow::Result<()> {
        // The page's own script can't reach a Turnstile inside another origin's frame, so it is
        // never the one getResponse() answered for.
        let page = FakePage::default();
        {
            let mut state = page.state();
            state.tokens = vec!["passed-token".into()];
            state.live = true;
            state.embedded_widget = true;
        }
        let backend = FakeBackend::tokens(&["minted-fresh-token"]);
        let (result, _) = run_with_method(
            &page,
            &backend,
            &CancellationToken::new(),
            Duration::from_secs(120),
            None,
        )
        .await?;
        assert_eq!(result.method, SolveMethod::AutoPass);
        assert!(backend.tasks().is_empty());
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_a_live_token_asked_about_again_is_solved_fresh() -> anyhow::Result<()> {
        let page = FakePage::default();
        {
            let mut state = page.state();
            state.tokens = vec!["used-token".into()];
            state.live = true;
        }
        let backend = FakeBackend::tokens(&["minted-fresh-token"]);
        let reservations = Arc::<TabReservations>::default();
        let cancel = CancellationToken::new();
        let budget = Duration::from_secs(120);
        let (first, _) = run_on(&reservations, &page, &backend, &cancel, budget, None).await?;
        assert_eq!(first.reason, SolveReason::AutoPassed);
        // The site used or refused it but the page still holds it: a second call buys fresh.
        let (second, _) = run_on(&reservations, &page, &backend, &cancel, budget, None).await?;
        assert_eq!(second.method, SolveMethod::Token);
        assert_eq!(backend.tasks().len(), 1);
        assert_eq!(page.state().applied_tokens, vec!["minted-fresh-token"]);
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_read_script_calls_a_token_live_only_when_turnstile_holds_it_unexpired()
    -> anyhow::Result<()> {
        use browseros_mcp::framework::execute_tool;
        let ctx = script_context().await;
        // (input values, what turnstile.getResponse returns, isExpired, .cf-turnstile sitekeys, live)
        for (inputs, response, expired, containers, live) in [
            (vec!["own"], "own", false, vec![], true),
            (vec!["own"], "own", true, vec![], false),
            (vec!["written-by-neo"], "own", false, vec![], false),
            (vec!["own"], "", false, vec![], false),
            (vec![], "own", false, vec![], true),
            // Two fields, no container: the page can't tell the widgets apart, `run` counts frames.
            (vec!["", "own"], "own", false, vec![], true),
            (vec!["own"], "own", false, vec!["test-key"], true),
            // A passed container under another sitekey, beside the challenge's explicit widget.
            (vec!["", "own"], "own", false, vec!["other-key"], false),
            // The challenge's widget holds no field and a passed widget under another sitekey does.
            (vec!["own"], "own", false, vec!["other-key"], false),
            (vec![], "own", false, vec!["other-key"], false),
            (
                vec!["own"],
                "own",
                false,
                vec!["test-key", "other-key"],
                true,
            ),
            // Two containers share the sitekey, so the one found may not be the challenge's.
            (
                vec!["", "own"],
                "own",
                false,
                vec!["test-key", "test-key"],
                false,
            ),
        ] {
            let code = format!(
                r#"
                const inputs = {}.map(value => ({{ value }}));
                const containers = {}.map(key => ({{
                    getAttribute: name => name === 'data-sitekey' ? key : null,
                    querySelector: () => null,
                }}));
                const document = {{
                    querySelectorAll: selector => selector === 'input[name="cf-turnstile-response"]' ? inputs
                        : selector === '.cf-turnstile' ? containers : [],
                }};
                const window = {{ turnstile: {{ getResponse: () => {}, isExpired: () => {} }} }};
                return await {};
                "#,
                json!(inputs),
                json!(containers),
                json!(response),
                json!(expired),
                script(READ, &json!({"sitekey": "test-key"})),
            );
            let result = execute_tool(
                &browseros_mcp::tools::run::definition(),
                json!({"code": code}),
                &ctx,
            )
            .await
            .map_err(|error| anyhow::anyhow!("{error}"))?;
            let output = result
                .structured_content
                .ok_or_else(|| anyhow::anyhow!("missing script result"))?;
            assert_eq!(output["ok"], true, "{inputs:?}: {output}");
            assert_eq!(
                output["value"]["live"],
                json!(live),
                "{inputs:?} {response} {expired}"
            );
        }
        Ok(())
    }

    #[test]
    fn tests_that_prior_tokens_debug_redacts_token_values() {
        let prior = PriorTokens::from_read(&json!({"tokens": ["secret-prior-token"]}));
        let debug = format!("{prior:?}");
        assert_eq!(debug, "PriorTokens(<1 redacted>)");
        assert!(!debug.contains("secret-prior-token"));
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_stale_token_without_checkbox_skips_wait_and_mints_fresh_token()
    -> anyhow::Result<()> {
        let page = FakePage::default();
        {
            let mut state = page.state();
            state.tokens = vec!["stale-token".into()];
            state.callback = true;
        }
        let backend = FakeBackend::tokens(&["minted-fresh-token"]);
        let started = Instant::now();
        let (result, events) = run_with_method(
            &page,
            &backend,
            &CancellationToken::new(),
            Duration::from_secs(120),
            None,
        )
        .await?;
        let called_at = backend.called_at();
        let first_call = called_at
            .first()
            .copied()
            .ok_or_else(|| anyhow::anyhow!("provider was never called"))?;
        assert!(
            first_call.duration_since(started) < Duration::from_secs(1),
            "stale token must skip the 8 s auto-pass wait and 6 s checkbox poll before calling the provider"
        );
        assert_eq!(backend.tasks().len(), 1);
        assert_eq!(page.state().applied_tokens, vec!["minted-fresh-token"]);
        assert_eq!(
            (result.status, result.method, result.reason),
            (
                SolveStatus::TokenApplied,
                SolveMethod::Token,
                SolveReason::AwaitingSubmit,
            )
        );
        assert_eq!(result.paid_tasks, 1);
        assert!(!matches!(
            result.reason,
            SolveReason::AutoPassed | SolveReason::CheckboxPassed | SolveReason::AlreadyPassed
        ));
        assert!(
            events
                .iter()
                .all(|event| event.data["method"] != "auto_pass"),
            "no auto_pass solving event should be emitted when prior tokens exist"
        );
        let events_json = serde_json::to_string(&events)?;
        assert!(!events_json.contains("stale-token"));
        assert!(!events_json.contains("minted-fresh-token"));
        assert!(!result.message.contains("stale-token"));
        assert!(!result.message.contains("minted-fresh-token"));
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_stale_token_with_checkbox_passes_when_click_yields_different_token()
    -> anyhow::Result<()> {
        let page = FakePage::default();
        {
            let mut state = page.state();
            state.tokens = vec!["stale-token".into()];
            state.rect = Some(Rect {
                x: 130.0,
                y: 220.0,
                width: 24.0,
                height: 24.0,
            });
            state.pass_on_click = true;
            state.click_token = "fresh-checkbox-token".into();
        }
        let backend = FakeBackend::token();
        let started = Instant::now();
        let (result, events) = run_with_method(
            &page,
            &backend,
            &CancellationToken::new(),
            Duration::from_secs(120),
            None,
        )
        .await?;
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "stale token with an immediately visible checkbox must not wait 8 s"
        );
        assert_eq!(page.state().clicks.len(), 1);
        assert_eq!(result.attempts.checkbox, 1);
        assert!(backend.tasks().is_empty());
        assert_eq!(result.paid_tasks, 0);
        assert_eq!(
            (result.status, result.method, result.reason),
            (
                SolveStatus::Solved,
                SolveMethod::Checkbox,
                SolveReason::CheckboxPassed,
            )
        );
        assert!(
            events
                .iter()
                .all(|event| event.data["method"] != "auto_pass"),
            "no auto_pass solving event should be emitted when prior tokens exist"
        );
        assert!(
            events
                .iter()
                .any(|event| event.data["method"] == "checkbox"),
            "checkbox solving event must be emitted"
        );
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_stale_token_with_checkbox_falls_back_to_paid_token_when_click_yields_nothing_new()
    -> anyhow::Result<()> {
        let page = FakePage::default();
        {
            let mut state = page.state();
            state.tokens = vec!["stale-token".into()];
            state.rect = Some(Rect {
                x: 130.0,
                y: 220.0,
                width: 24.0,
                height: 24.0,
            });
            state.pass_on_click = false;
            state.callback = true;
        }
        let backend = FakeBackend::tokens(&["minted-after-click"]);
        let (result, events) = run_with_method(
            &page,
            &backend,
            &CancellationToken::new(),
            Duration::from_secs(120),
            None,
        )
        .await?;
        assert_eq!(
            page.state().clicks.len(),
            1,
            "stale-token path tries the visible checkbox once before falling back to a paid token"
        );
        assert_eq!(result.attempts.checkbox, 1);
        assert_eq!(backend.tasks().len(), 1);
        assert_eq!(page.state().applied_tokens, vec!["minted-after-click"]);
        assert_eq!(
            (result.status, result.method, result.reason),
            (
                SolveStatus::TokenApplied,
                SolveMethod::Token,
                SolveReason::AwaitingSubmit,
            )
        );
        assert_eq!(result.paid_tasks, 1);
        assert!(
            events
                .iter()
                .all(|event| event.data["method"] != "auto_pass")
        );
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_unchanged_stale_token_does_not_short_circuit_paid_path_rereads()
    -> anyhow::Result<()> {
        let page = FakePage::default();
        {
            let mut state = page.state();
            state.tokens = vec!["stale-dom-token".into(), "stale-api-token".into()];
            state.callback = true;
        }
        let backend = FakeBackend::tokens(&["minted-paid-token"]);
        let result = finish(&page, &backend).await?;
        assert_eq!(
            page.state().polls,
            3,
            "entry snapshot plus both pre-provider and post-provider re-reads in token() must run"
        );
        assert_eq!(backend.tasks().len(), 1);
        assert_eq!(page.state().applied_tokens, vec!["minted-paid-token"]);
        assert_eq!(
            (result.status, result.method, result.reason),
            (
                SolveStatus::TokenApplied,
                SolveMethod::Token,
                SolveReason::AwaitingSubmit,
            )
        );
        assert_eq!(result.paid_tasks, 1);
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_retry_after_applied_token_mints_and_applies_again() -> anyhow::Result<()> {
        let page = FakePage::default();
        page.state().callback = true;
        let backend = FakeBackend::tokens(&["minted-first-token", "minted-second-token"]);

        let first = finish(&page, &backend).await?;
        assert_eq!(
            (first.status, first.method, first.reason, first.paid_tasks),
            (
                SolveStatus::TokenApplied,
                SolveMethod::Token,
                SolveReason::AwaitingSubmit,
                1,
            )
        );
        assert_eq!(page.state().tokens, vec!["minted-first-token"]);

        let retry_started = Instant::now();
        let (second, retry_events) = run_with_method(
            &page,
            &backend,
            &CancellationToken::new(),
            Duration::from_secs(120),
            None,
        )
        .await?;
        assert_eq!(
            (
                second.status,
                second.method,
                second.reason,
                second.paid_tasks,
            ),
            (
                SolveStatus::TokenApplied,
                SolveMethod::Token,
                SolveReason::AwaitingSubmit,
                1,
            )
        );
        let called_at = backend.called_at();
        let second_call = called_at
            .get(1)
            .copied()
            .ok_or_else(|| anyhow::anyhow!("second provider task was never called"))?;
        assert!(
            second_call.duration_since(retry_started) < Duration::from_secs(1),
            "retry sees the first run's applied token as prior and skips the 8 s wait"
        );
        assert!(
            retry_events
                .iter()
                .all(|event| event.data["method"] != "auto_pass")
        );
        assert_eq!(backend.tasks().len(), 2);
        assert_eq!(
            page.state().applied_tokens,
            vec!["minted-first-token", "minted-second-token"]
        );
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_forced_token_method_with_stale_token_still_mints_and_applies()
    -> anyhow::Result<()> {
        let page = FakePage::default();
        {
            let mut state = page.state();
            state.tokens = vec!["stale-token".into()];
            state.callback = true;
        }
        let backend = FakeBackend::tokens(&["minted-forced-token"]);
        let started = Instant::now();
        let (result, events) = run_with_method(
            &page,
            &backend,
            &CancellationToken::new(),
            Duration::from_secs(120),
            Some(super::super::config::ForcedMethod::Token),
        )
        .await?;
        let called_at = backend.called_at();
        let first_call = called_at
            .first()
            .copied()
            .ok_or_else(|| anyhow::anyhow!("provider was never called"))?;
        assert_eq!(first_call.duration_since(started), Duration::ZERO);
        assert_eq!(backend.tasks().len(), 1);
        assert_eq!(page.state().applied_tokens, vec!["minted-forced-token"]);
        assert_eq!(
            (result.status, result.method, result.reason),
            (
                SolveStatus::TokenApplied,
                SolveMethod::Token,
                SolveReason::AwaitingSubmit,
            )
        );
        assert_eq!(result.paid_tasks, 1);
        assert!(page.state().clicks.is_empty());
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].data["method"], "token");
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_slow_entry_read_with_stale_token_still_mints_fresh_token()
    -> anyhow::Result<()> {
        let page = FakePage::default();
        {
            let mut state = page.state();
            state.tokens = vec!["stale-token".into()];
            state.delay = Duration::from_secs(10);
            state.delay_once = true;
            state.callback = true;
        }
        let backend = FakeBackend::tokens(&["minted-after-slow-entry"]);
        let started = Instant::now();
        let (result, events) = run_with_method(
            &page,
            &backend,
            &CancellationToken::new(),
            Duration::from_secs(120),
            None,
        )
        .await?;
        let called_at = backend.called_at();
        let first_call = called_at
            .first()
            .copied()
            .ok_or_else(|| anyhow::anyhow!("provider was never called"))?;
        assert_eq!(
            first_call.duration_since(started),
            Duration::from_secs(10),
            "flow waits for the slow entry snapshot rather than falling back to an empty prior, then skips the 8 s auto-pass wait"
        );
        assert_eq!(backend.tasks().len(), 1);
        assert_eq!(page.state().applied_tokens, vec!["minted-after-slow-entry"]);
        assert_eq!(
            (result.status, result.method, result.reason),
            (
                SolveStatus::TokenApplied,
                SolveMethod::Token,
                SolveReason::AwaitingSubmit,
            )
        );
        assert_eq!(result.paid_tasks, 1);
        assert_ne!(result.reason, SolveReason::AutoPassed);
        assert!(
            events
                .iter()
                .all(|event| event.data["method"] != "auto_pass"),
            "no auto_pass solving event should be emitted when the slow entry snapshot found a stale token"
        );
        Ok(())
    }

    struct FixturePage {
        client: reqwest::Client,
        endpoint: String,
        session: String,
    }

    impl FixturePage {
        async fn call<T: serde::de::DeserializeOwned>(
            &self,
            op: &str,
            data: Value,
        ) -> Result<T, PageError> {
            let response = self
                .client
                .post(&self.endpoint)
                .json(&json!({"op": op, "session": self.session, "data": data}))
                .send()
                .await
                .map_err(|_| PageError::Browser("fixture bridge unavailable".into()))?;
            if !response.status().is_success() {
                return Err(PageError::Browser("fixture bridge operation failed".into()));
            }
            response
                .json()
                .await
                .map_err(|_| PageError::Browser("invalid fixture bridge response".into()))
        }
    }

    impl CaptchaPage for FixturePage {
        async fn eval_main(&self, expression: &str) -> Result<Value, PageError> {
            self.call("eval", json!({"expression": expression})).await
        }
        async fn frames(&self) -> Result<Vec<FrameRef>, PageError> {
            self.call("frames", json!({})).await
        }
        async fn eval_in_frame(
            &self,
            frame: &FrameRef,
            expression: &str,
        ) -> Result<Value, PageError> {
            self.call(
                "frame_eval",
                json!({"frame": frame, "expression": expression}),
            )
            .await
        }
        async fn query_rect_in_frame(
            &self,
            frame: &FrameRef,
            selector: &str,
        ) -> Result<Option<Rect>, PageError> {
            self.call("rect", json!({"frame": frame, "selector": selector}))
                .await
        }
        async fn click_at(&self, x: f64, y: f64) -> Result<(), PageError> {
            self.call("click", json!({"x": x, "y": y})).await
        }
        async fn screenshot_clip(&self, _: Rect) -> Result<String, PageError> {
            Err(PageError::Browser("unexpected screenshot".into()))
        }
        async fn document(&self) -> Result<DocumentId, PageError> {
            self.call("document", json!({})).await
        }
    }

    #[tokio::test]
    #[ignore = "requires an owned dev browser and local CAPTCHA_TURNSTILE_LIVE_BRIDGE"]
    async fn tests_that_live_cloudflare_test_keys_follow_the_free_paths() -> anyhow::Result<()> {
        let endpoint = std::env::var("CAPTCHA_TURNSTILE_LIVE_BRIDGE")?;
        let client = reqwest::Client::new();
        for (route, method, reason) in [
            (
                "turnstile-auto",
                SolveMethod::AutoPass,
                SolveReason::AutoPassed,
            ),
            (
                "turnstile-force",
                SolveMethod::Checkbox,
                SolveReason::CheckboxPassed,
            ),
            (
                "turnstile-block",
                SolveMethod::AutoPass,
                SolveReason::NoProvider,
            ),
        ] {
            let mut page = FixturePage {
                client: client.clone(),
                endpoint: endpoint.clone(),
                session: String::new(),
            };
            page.session = page.call("new", json!({"route": route})).await?;
            let document = page.document().await?;
            let backend = FakeBackend::error(ProviderErrorKind::NotConfigured);
            let reservations = Arc::<TabReservations>::default();
            let lease = reservations
                .try_reserve(42, "cap_live")
                .map_err(|_| anyhow::anyhow!("unexpected busy page"))?;
            let events = EventLog::new(CaptchaEventBus::new(), "cap_live".into(), 42);
            let mut challenge = challenge();
            challenge.sitekey = None;
            let result = solve(
                &SolveCtx {
                    page: &page,
                    backend: &backend,
                    payments: &Default::default(),
                    events: &events,
                    lease: &lease,
                    cancel: &CancellationToken::new(),
                    deadline: Instant::now() + Duration::from_secs(90),
                    page_url: document.url.clone(),
                    document,
                    user_agent: None,
                    forced_method: None,
                },
                &challenge,
            )
            .await;
            page.call::<Value>(
                "record",
                json!({"route": route, "status": result.status,
                "method": result.method, "reason": result.reason, "attempts": result.attempts,
                "paidTasks": result.paid_tasks}),
            )
            .await?;
            assert_eq!(result.reason, reason, "{route}: {}", result.message);
            if route != "turnstile-block" {
                assert_eq!(result.method, method);
            }
            assert_eq!(result.paid_tasks, 0);
            assert!(backend.tasks().is_empty());
        }
        Ok(())
    }
}
