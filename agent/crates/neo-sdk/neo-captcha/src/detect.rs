use std::{collections::VecDeque, future::Future, time::Duration};

use futures_util::stream::{FuturesUnordered, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::time::{Instant, timeout_at};
use url::Url;

/// Per-child-frame DOM scan timeout so one stalled sibling frame cannot starve readable CAPTCHA
/// frames behind it within `detect`'s budget.
const CHILD_SCAN_TIMEOUT: Duration = Duration::from_millis(750);
/// Maximum concurrent child-frame DOM scans inside `detect::scan`.
const MAX_CONCURRENT_CHILD_SCANS: usize = 16;

use super::{
    page::CaptchaPage,
    types::{
        CaptchaKind, Challenge, ChallengeState, Detection, FrameRef, PageError, Rect, ScanOutcome,
    },
};

/// The document and its nested shadow roots, shared by detection and the Cloudflare wall check.
const DOM_QUERIES: &str = r#"
const scope = document;
const closed = new Map(closedRoots.map(r => [r.host, r]));
const queryRoots = root => {
    const list = [root];
    for (const r of list) for (const e of r.querySelectorAll('*')) {
        const s = e.shadowRoot || closed.get(e);
        if (s) list.push(s);
    }
    return list;
};
const scopes = queryRoots(scope);
const all = (s, root = scope) => (root === scope ? scopes : queryRoots(root)).flatMap(r => [...r.querySelectorAll(s)]);
"#;

/// Detection's DOM pass over one document, in the adapter's DOM world.
const DOM_SCAN: &str = r#"
const widgets = [], roots = [], frames = [], candidates = [];
let complete = !truncated;
const closest = (e, selector) => {
    for (let p = e; p; p = p.parentElement || p.getRootNode().host) if (p.matches(selector)) return p;
    return null;
};
const visible = (e, onScreen = false) => {
    if (!e || !e.isConnected) return false;
    for (let p = e; p; p = p.parentElement || p.getRootNode().host) {
        const s = getComputedStyle(p);
        if (s.display === 'none' || s.visibility === 'hidden' || s.visibility === 'collapse' || s.opacity === '0') return false;
    }
    const r = e.getBoundingClientRect();
    return r.width > 0 && r.height > 0 && (!onScreen || (r.bottom > 0 && r.right > 0 && r.top < innerHeight && r.left < innerWidth));
};
const vendorHost = raw => {
    try { return /(^|\.)(google\.com|recaptcha\.net|hcaptcha\.com|challenges\.cloudflare\.com|geetest\.com|geevisit\.com|awswaf\.com|arkoselabs\.com|arkoselabs\.cn|funcaptcha\.com)$/.test(new URL(raw).hostname); }
    catch { return false; }
};
const addresses = [...new Set([
    ...all('script[src]').map(e => e.src),
    ...(scope === document ? performance.getEntriesByType('resource').map(e => e.name) : [])
])].filter(vendorHost);
const add = (e, kind, state, list = widgets) => {
    const field = ({turnstile:'input[name="cf-turnstile-response"]', hcaptcha:'textarea[name="h-captcha-response"]',
        geetest:'[name="geetest_validate"], [name="geetest_seccode"], [name="captcha_output"]',
        aws_waf:'[name="aws-waf-token"], [name="captcha_voucher"]'})[kind] || 'textarea[name="g-recaptcha-response"]';
    const response = kind === 'arkose' || kind === 'perimeterx' ? null : e && (e.matches(field) ? e : all(field, e)[0]);
    const a = name => e?.getAttribute('data-' + name) || null;
    const w = {kind, inferred: !e, state, hasResponse: Boolean(response?.value.trim()), invisible: a('size') === 'invisible', enterprise: false,
        sitekey: a('sitekey') || a('pkey') || a('captcha-id') || a('gt') || a('api-key') || e?.getAttribute('apiKey') || null,
        recaptchaS: a('s'), action: a('action'), cdata: a('cdata'), callback: a('callback'), frameUrls: []};
    list.push(w);
    if (list === widgets) roots.push(e);
    return w;
};
for (const e of all('.g-recaptcha[data-sitekey], .cf-turnstile, .h-captcha')) {
    const kind = e.matches('.cf-turnstile') ? 'turnstile' : e.matches('.h-captcha') ? 'hcaptcha' : 'recaptcha_v2';
    if (visible(e) || (kind === 'recaptcha_v2' && e.dataset.size === 'invisible'))
        add(e, kind, kind === 'recaptcha_v2' ? (e.dataset.size === 'invisible' ? 'widget_only' : 'unknown') : 'active');
}
for (const [selector, kind] of [['textarea[name="g-recaptcha-response"]', 'recaptcha_v2'], ['input[name="cf-turnstile-response"]', 'turnstile']]) {
    for (const e of all(selector)) {
        if (kind === 'recaptcha_v2' && e.parentElement?.querySelector('textarea[name="h-captcha-response"]')) continue;
        if (closest(e, '.g-recaptcha, .cf-turnstile, .h-captcha')) continue;
        // Both vendors render the response field beside the wrapper of the widget's iframe.
        // Hidden explicit-render containers stay passive unless a visible vendor frame promotes them.
        const parent = e.parentElement;
        const root = parent && all(selector, parent).length === 1 ? parent : e;
        add(root, kind, visible(root) ? 'unknown' : 'widget_only');
    }
}
const goku = vendor ? vendor.goku : null;
const awsAddress = addresses.some(raw => /(^|\.)captcha\.awswaf\.com$/.test(new URL(raw).hostname));
const awsCaptcha = goku === true || awsAddress;
for (const [selector, kind] of [['[class*="geetest_"]', 'geetest'],
    ['awswaf-captcha, [id*="awswaf"], [class*="awswaf"]' + (awsCaptcha ? ', #captcha-container' : ''), 'aws_waf'],
    ['[id*="funcaptcha"], [class*="funcaptcha"], [data-pkey]', 'arkose']]) {
    const e = all(selector).find(e => visible(e));
    if (e) add(e, kind, 'active');
}
// PerimeterX (HUMAN)'s press-and-hold check shows as its frame over the page,
// `iframe#px-captcha-modal` (inserted hidden, shown when it challenges), or as its challenge
// container, `#px-captcha` holding the challenge's frames (HUMAN's documented container, in its
// block page and inside that modal; its own sensor tests the same). Neither mark is on a page it
// is not challenging. Its sensor script and `_pxAppId` are on every page of a site it guards, the
// button's id is random per load, and its labels are translated, so none of those counts.
const px = all('iframe#px-captcha-modal, #px-captcha')
    .find(e => visible(e, true) && (e.matches('iframe') || all('iframe', e).length > 0));
if (px) add(px, 'perimeterx', 'active');
// A child document's own gokuProps is read in its page world only when this finds something.
if (goku === null && !awsAddress && !widgets.some(w => w.kind === 'aws_waf')) {
    const e = all('#captcha-container').find(e => visible(e));
    if (e) add(e, 'aws_waf', 'active', candidates);
}
for (const f of all('iframe')) {
    if (!vendorHost(f.src)) continue;
    for (let p = f.parentElement || f.getRootNode().host; p; p = p.parentElement || p.getRootNode().host) {
        const i = roots.indexOf(p);
        if (i >= 0) { widgets[i].frameUrls.push(f.src); break; }
    }
}
for (const e of all('iframe')) frames.push({url: e.src, visible: visible(e, /\/bframe(?:\?|$)/.test(e.src))});
const anchor = all('#recaptcha-anchor')[0];
const checked = anchor ? anchor.getAttribute('aria-checked') === 'true' : null;
const expired = !!anchor && anchor.classList.contains('recaptcha-checkbox-expired');
"#;

/// The page's own CAPTCHA settings, read in its main world as JSON. No DOM call: elements a
/// grecaptcha client holds are counted, never touched. A setting is passed on whole: a shortened
/// one would reach a provider as if it were the page's.
const VENDOR_SCAN: &str = r#"(() => { /* captcha:vendor */
let complete = true;
const text = v => typeof v === 'string' ? v : null;
const raw = window.___grecaptcha_cfg?.clients || {};
const keys = Object.keys(raw);
if (keys.length > 64) complete = false;
const clients = [];
for (const key of keys.slice(0, 64)) {
    const meta = {}, seen = new WeakSet(), queue = [[raw[key], 0]];
    let count = 0, nodes = 0;
    while (queue.length && count++ < 256) {
        const [value, depth] = queue.shift();
        if (!value || typeof value !== 'object' || seen.has(value)) continue;
        seen.add(value);
        if (value instanceof Element) { nodes++; continue; }
        if (depth > 6) { complete = false; continue; }
        for (const [k, descriptor] of Object.entries(Object.getOwnPropertyDescriptors(value))) {
            if (!('value' in descriptor)) continue;
            const v = descriptor.value;
            if (['sitekey', 'action', 's', 'size', 'callback', 'promise-callback'].includes(k)) {
                const dest = k === 's' ? 'recaptchaS' : k === 'promise-callback' ? 'callback' : k;
                if (typeof v === 'string') meta[dest] = v;
                if (dest === 'callback' && typeof v === 'function') meta.callback = '<inline>';
            }
            if (v && typeof v === 'object') queue.push([v, depth + 1]);
        }
    }
    if (queue.length) complete = false;
    clients.push({...meta, id: /^\d{1,9}$/.test(key) ? Number(key) : null, nodes});
}
return {complete, enterprise: !!window.grecaptcha?.enterprise, clients,
    turnstile: typeof window.turnstile !== 'undefined', geetest: typeof window.initGeetest === 'function',
    awsWaf: typeof window.AwsWafCaptcha !== 'undefined', arkose: typeof window.ArkoseEnforcement !== 'undefined',
    goku: typeof window.gokuProps !== 'undefined', awsKey: text(window.gokuProps?.key) || text(window.apiKey),
    cfChlOpt: !!window._cf_chl_opt};
})()"#;

/// One child document's AWS settings, read in its main world when its DOM scan found a
/// `#captcha-container` that only `gokuProps` makes an AWS widget.
const VENDOR_GATE: &str = "(() => { /* captcha:gate */ const text = v => typeof v === 'string' ? v : null; return {goku: typeof window.gokuProps !== 'undefined', awsKey: text(window.gokuProps?.key) || text(window.apiKey)}; })()";

/// The top document's join of the vendor settings with its DOM, after `DOM_SCAN`.
const JOIN_SCAN: &str = r#"
const enterprise = !!vendor.enterprise;
const renderUrl = all('script[src]').map(e => { try { return new URL(e.src); } catch { return null; } })
    .find(u => u && /\/recaptcha\/(api|enterprise)\.js$/.test(u.pathname) && u.searchParams.get('render') && u.searchParams.get('render') !== 'explicit');
const renderKey = renderUrl?.searchParams.get('render') || null;
// reCAPTCHA names a widget's response field after the client id it returned from render().
const widgetId = i => {
    const r = roots[i];
    if (!r || !widgets[i].kind.startsWith('recaptcha')) return null;
    const field = r.matches('textarea[name="g-recaptcha-response"]') ? r : all('textarea[name="g-recaptcha-response"]', r)[0];
    const m = field && /^g-recaptcha-response(?:-(\d+))?$/.exec(field.id);
    return m ? Number(m[1] ?? 0) : null;
};
const ids = widgets.map((w, i) => widgetId(i));
const configured = new Set();
const unique = test => {
    const found = widgets.flatMap((w, i) => !configured.has(i) && w.kind.startsWith('recaptcha') && test(i) ? [i] : []);
    if (found.length > 1) complete = false;
    return found.length === 1 ? found[0] : found.length ? null : -1;
};
const configs = (vendor.clients || []).map(meta => ({meta, v3: !!renderKey && (!meta.sitekey || meta.sitekey === renderKey)}));
configs.sort((a, b) => Number(!a.meta.nodes) - Number(!b.meta.nodes));
for (const {meta, v3} of configs) {
    const {id} = meta;
    let index = id == null ? -1 : unique(i => ids[i] === id);
    if (index === -1 && meta.sitekey) index = unique(i => ids[i] == null && widgets[i].sitekey === meta.sitekey);
    if (index === null) continue;
    if (index === -1) {
        if (!v3 && meta.size !== 'invisible' && meta.nodes) continue;
        add(null, v3 ? 'recaptcha_v3' : 'recaptcha_v2', 'widget_only'); index = widgets.length - 1;
    } else if (!visible(roots[index]) && meta.size !== 'invisible' && !v3) continue;
    configured.add(index);
    const w = widgets[index];
    for (const key of ['sitekey', 'action', 'recaptchaS', 'callback']) w[key] ||= meta[key] || null;
    w.invisible ||= meta.size === 'invisible';
    if (w.invisible && w.state === 'unknown') w.state = 'widget_only';
    w.enterprise = enterprise || !!renderUrl?.pathname.includes('enterprise');
    if (v3) { w.kind = 'recaptcha_v3'; w.state = 'widget_only'; }
}
if (!widgets.some(w => w.kind.startsWith('recaptcha')) && (renderKey || all('.grecaptcha-badge').some(e => visible(e)))) {
    const w = add(null, 'recaptcha_v3', 'widget_only'); w.sitekey = renderKey; w.enterprise = enterprise;
}
for (const w of widgets.filter(w => w.kind.startsWith('recaptcha'))) w.enterprise ||= enterprise;
if (vendor.turnstile && !widgets.some(w => w.kind === 'turnstile')) add(null, 'turnstile', 'widget_only');
for (const [present, kind] of [[vendor.geetest, 'geetest'], [vendor.awsWaf, 'aws_waf'], [vendor.arkose, 'arkose']])
    if (present && !widgets.some(w => w.kind === kind)) add(null, kind, 'widget_only');
for (const w of widgets.filter(w => w.kind === 'aws_waf')) w.sitekey ||= vendor.awsKey || null;
if (wall || vendor.cfChlOpt) add(null, 'cloudflare_challenge', 'active').marker = !wall;
"#;

const CLOUDFLARE_WALL: &str = r#"
// A Cloudflare wall loads the page's own challenge script. Bot management's background script
// (/cdn-cgi/challenge-platform/scripts/precursor/) sets _cf_chl_opt on ordinary pages too.
const challengeScript = all('script[src]').some(e => {
    try { const u = new URL(e.src); return u.origin === location.origin && /^\/cdn-cgi\/challenge-platform\/h\/[^/]+\/orchestrate\/(chl_page|jsch|managed|captcha)\//.test(u.pathname); }
    catch { return false; }
});
const wall = /^Just a moment/i.test(document.title) || all('#challenge-form').length > 0 || challengeScript
    || location.pathname.startsWith('/cdn-cgi/challenge-platform/');
"#;

/// The DOM function `CaptchaPage::scan_dom` runs. `vendor` is the top document's settings;
/// `None` scans a child document, whose settings stay unread.
fn dom_script(vendor: Option<&Vendor>) -> String {
    let settings = vendor
        .and_then(|vendor| serde_json::to_string(vendor).ok())
        .unwrap_or_else(|| "null".to_owned());
    let (wall, join) = if vendor.is_some() {
        (CLOUDFLARE_WALL, JOIN_SCAN)
    } else {
        ("", "")
    };
    format!(
        "function(closedRoots, truncated) {{ /* captcha:dom */ const vendor = {settings}; {DOM_QUERIES} {DOM_SCAN} {wall} {join} return {{widgets, candidates, frames, addresses, checked, expired, complete, top: window === window.top, url: location.href}}; }}"
    )
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Vendor {
    complete: bool,
    enterprise: bool,
    clients: Vec<Client>,
    turnstile: bool,
    geetest: bool,
    aws_waf: bool,
    arkose: bool,
    goku: bool,
    aws_key: Option<String>,
    cf_chl_opt: bool,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Client {
    id: Option<u32>,
    sitekey: Option<String>,
    action: Option<String>,
    recaptcha_s: Option<String>,
    size: Option<String>,
    callback: Option<String>,
    nodes: u32,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Gate {
    goku: bool,
    aws_key: Option<String>,
}

#[derive(Deserialize)]
struct Probe {
    widgets: Vec<Widget>,
    #[serde(default)]
    candidates: Vec<Widget>,
    frames: Vec<Visibility>,
    checked: Option<bool>,
    expired: bool,
    complete: bool,
    #[serde(default)]
    addresses: Vec<String>,
    #[serde(default)]
    top: bool,
    url: Option<String>,
}

#[derive(Deserialize)]
struct Widget {
    #[serde(flatten)]
    challenge: Challenge,
    #[serde(rename = "frameUrl")]
    frame_url: Option<String>,
    /// Every vendor-host iframe the widget's root owns, in document order.
    #[serde(default, rename = "frameUrls")]
    frame_urls: Vec<String>,
    #[serde(default)]
    inferred: bool,
    /// A Cloudflare challenge seen only through bot management's `_cf_chl_opt`, which ordinary
    /// pages carry too. It stands for a challenge only when the page shows nothing else.
    #[serde(default)]
    marker: bool,
    /// Ordering hint only: true when the widget already holds a response value or a checked
    /// reCAPTCHA anchor. Never changes `state` and is never serialized into `Challenge`.
    #[serde(default, rename = "hasResponse")]
    has_response: bool,
}

impl Widget {
    fn is_cloudflare_wall(&self) -> bool {
        self.challenge.kind == CaptchaKind::CloudflareChallenge
            && self.challenge.host_frame.is_none()
            && !self.marker
    }

    fn new(kind: CaptchaKind) -> Self {
        Self {
            challenge: Challenge {
                kind,
                state: ChallengeState::Unknown,
                frame: None,
                challenge_frame: None,
                host_frame: None,
                sitekey: None,
                invisible: false,
                enterprise: false,
                recaptcha_s: None,
                action: None,
                cdata: None,
                callback: None,
            },
            frame_url: None,
            frame_urls: vec![],
            inferred: true,
            marker: false,
            has_response: false,
        }
    }

    /// The first owned iframe of this widget's own kind.
    fn own_frame(&mut self) {
        if self.frame_url.is_none() {
            let kind = self.challenge.kind;
            self.frame_url = self.frame_urls.iter().find_map(|raw| {
                frame_kind(raw)
                    .filter(|(frame, _)| matches_kind(*frame, kind))
                    .map(|_| raw.clone())
            });
        }
    }

    fn merge(&mut self, mut other: Self) {
        let state = if self.challenge.challenge_frame.is_some()
            || other.challenge.challenge_frame.is_some()
        {
            ChallengeState::Active
        } else {
            [self.challenge.state, other.challenge.state]
                .into_iter()
                .max_by_key(|state| match state {
                    ChallengeState::Active => 2,
                    ChallengeState::Unknown => 1,
                    ChallengeState::WidgetOnly => 0,
                })
                .unwrap_or(ChallengeState::WidgetOnly)
        };
        if self.inferred && !other.inferred {
            std::mem::swap(self, &mut other);
        }
        let w = &mut self.challenge;
        let extra = other.challenge;
        w.state = state;
        w.frame = w.frame.take().or(extra.frame);
        w.challenge_frame = w.challenge_frame.take().or(extra.challenge_frame);
        w.sitekey = w.sitekey.take().or(extra.sitekey);
        w.recaptcha_s = w.recaptcha_s.take().or(extra.recaptcha_s);
        w.action = w.action.take().or(extra.action);
        w.cdata = w.cdata.take().or(extra.cdata);
        w.callback = w.callback.take().or(extra.callback);
        w.enterprise |= extra.enterprise;
        w.invisible |= extra.invisible;
        self.frame_url = self.frame_url.take().or(other.frame_url);
        self.has_response |= other.has_response;
    }
}

#[derive(Deserialize)]
struct Visibility {
    url: String,
    visible: bool,
    #[serde(skip)]
    host_frame: Option<FrameRef>,
}

async fn bounded<T>(
    deadline: Instant,
    future: impl Future<Output = Result<T, PageError>>,
) -> Result<T, PageError> {
    timeout_at(deadline, future)
        .await
        .map_err(|_| PageError::Timeout)?
}

fn partial<T>(result: Result<T, PageError>, complete: &mut bool) -> Result<Option<T>, PageError> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error @ (PageError::Closed | PageError::Cancelled)) => Err(error),
        Err(_) => {
            *complete = false;
            Ok(None)
        }
    }
}

fn decode<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, PageError> {
    serde_json::from_value(value).map_err(|_| PageError::Browser("invalid CAPTCHA scan".into()))
}

fn decode_probe(value: Value) -> Result<Probe, PageError> {
    let mut probe: Probe = decode(value)?;
    for widget in probe.widgets.iter_mut().chain(&mut probe.candidates) {
        widget.own_frame();
    }
    Ok(probe)
}

/// A vendor frame of `frame` kind can belong to a widget of `widget` kind.
fn matches_kind(frame: CaptchaKind, widget: CaptchaKind) -> bool {
    frame == widget || (frame == CaptchaKind::RecaptchaV2 && widget == CaptchaKind::RecaptchaV3)
}

/// Page.getFrameTree omits the fragment that `location.href` keeps.
fn same_document(a: &str, b: &str) -> bool {
    a.split('#').next() == b.split('#').next()
}

pub async fn detect(page: &impl CaptchaPage, budget: Duration) -> Result<Detection, PageError> {
    let deadline = Instant::now() + budget;
    let mut document = bounded(deadline, page.document()).await?;
    let mut retried = false;
    loop {
        let (mut widgets, complete) = scan(page, deadline).await?;
        let mut result = Detection {
            outcome: ScanOutcome::Unknown,
            challenges: vec![],
            complete,
            document: document.clone(),
            cloudflare_wall: false,
        };
        match bounded(deadline, page.document()).await {
            Ok(after) if after != document => {
                document = after;
                if !retried && Instant::now() < deadline {
                    retried = true;
                    continue;
                }
                result.document = document;
                result.complete = false;
                return Ok(result);
            }
            other => {
                partial(other, &mut result.complete)?;
            }
        }
        result.complete &= Instant::now() < deadline;
        result.cloudflare_wall = widgets.iter().any(Widget::is_cloudflare_wall);
        result.challenges = widgets.drain(..).map(|w| w.challenge).collect();
        result.outcome = if !result.challenges.is_empty() {
            ScanOutcome::Detected
        } else if result.complete {
            ScanOutcome::None
        } else {
            ScanOutcome::Unknown
        };
        return Ok(result);
    }
}

/// Checks the top document with the same DOM rules used for detection. An incomplete probe
/// can establish that the wall is present, but cannot establish that it is gone.
pub(super) async fn cloudflare_wall(page: &impl CaptchaPage) -> Result<Option<bool>, PageError> {
    let probe = format!(
        "function(closedRoots, truncated) {{ /* captcha:cloudflare-wall */
        {DOM_QUERIES} {CLOUDFLARE_WALL}
        if (wall) return true;
        if (truncated || document.readyState === 'loading') return null;
        return false;
    }}"
    );
    decode(page.scan_dom(None, &probe).await?)
}

async fn scan(
    page: &impl CaptchaPage,
    deadline: Instant,
) -> Result<(Vec<Widget>, bool), PageError> {
    let mut complete = true;
    let mut widgets = Vec::new();
    let mut visibility = Vec::new();
    let mut addresses = Vec::new();
    let mut top_url = None;
    let vendor = partial(
        bounded(deadline, page.eval_main(VENDOR_SCAN))
            .await
            .and_then(decode::<Vendor>),
        &mut complete,
    )?
    .map_or_else(Vendor::default, |vendor| {
        complete &= vendor.complete;
        vendor
    });
    if let Some(probe) = partial(
        bounded(deadline, page.scan_dom(None, &dom_script(Some(&vendor))))
            .await
            .and_then(decode_probe),
        &mut complete,
    )? {
        complete &= probe.complete;
        widgets = probe.widgets;
        visibility = probe.frames;
        addresses.extend(probe.addresses.into_iter().map(|url| (url, None)));
        top_url = probe.url;
    }
    let frames_budget = deadline.saturating_duration_since(Instant::now()) / 2;
    let frames = match partial(
        bounded(deadline, page.scan_frames(Some(frames_budget))).await,
        &mut complete,
    )? {
        Some(list) => {
            complete &= list.complete;
            list.frames
        }
        None => Vec::new(),
    };
    let parents = partial(
        bounded(deadline, page.frame_parent_ids()).await,
        &mut complete,
    )?
    .unwrap_or_default();
    let is_top = |frame: &FrameRef, probe: Option<&Probe>| {
        probe.is_some_and(|p| p.top)
            || (frames.first() == Some(frame)
                && top_url
                    .as_deref()
                    .is_some_and(|url| same_document(url, &frame.url)))
    };
    let mut probes = Vec::with_capacity(frames.len());
    for widget in &mut widgets {
        let w = &mut widget.challenge;
        if w.kind == CaptchaKind::RecaptchaV2
            && !w.invisible
            && w.state == ChallengeState::WidgetOnly
        {
            w.state = ChallengeState::Unknown;
        }
    }
    let dom = dom_script(None);
    let mut child_probes: Vec<Option<Probe>> = (0..frames.len()).map(|_| None).collect();
    let mut pending_children: VecDeque<(usize, &FrameRef)> = frames
        .iter()
        .enumerate()
        .filter(|(_, frame)| !is_top(frame, None))
        .collect();
    let mut active_children = FuturesUnordered::new();
    let mut child_complete = true;
    let mut plain_timeout = false;
    loop {
        if Instant::now() >= deadline {
            if !pending_children.is_empty() {
                child_complete = false;
                pending_children.clear();
            }
        } else {
            while active_children.len() < MAX_CONCURRENT_CHILD_SCANS
                && let Some((index, frame)) = pending_children.pop_front()
            {
                let child_deadline = (Instant::now() + CHILD_SCAN_TIMEOUT).min(deadline);
                let dom_ref = dom.as_str();
                active_children.push(async move {
                    let probe = bounded(child_deadline, page.scan_dom(Some(frame), dom_ref))
                        .await
                        .and_then(decode_probe);
                    match probe {
                        Ok(mut probe) => {
                            let mut ok_complete = probe.complete;
                            if !probe.top && !probe.candidates.is_empty() {
                                match bounded(
                                    child_deadline,
                                    page.eval_in_frame_main(frame, VENDOR_GATE),
                                )
                                .await
                                .and_then(decode::<Gate>)
                                {
                                    Ok(gate) if gate.goku => {
                                        for mut candidate in probe.candidates.drain(..) {
                                            let key = &mut candidate.challenge.sitekey;
                                            *key = key.take().or_else(|| gate.aws_key.clone());
                                            probe.widgets.push(candidate);
                                        }
                                    }
                                    Ok(_) => {}
                                    Err(error @ (PageError::Closed | PageError::Cancelled)) => {
                                        return Err(error);
                                    }
                                    Err(_) => {
                                        ok_complete = false;
                                    }
                                }
                            }
                            Ok((index, Some(probe), ok_complete))
                        }
                        Err(error @ (PageError::Closed | PageError::Cancelled)) => Err(error),
                        // A frame outside every CAPTCHA host that answers too slowly (an ad, a
                        // chat widget on a slow exit) leaves the scan complete: each vendor frame
                        // nested in it is a frame of its own, scanned and judged by its own host.
                        // A frame with no web address yet (about:blank) may still become one.
                        Err(PageError::Timeout)
                            if (frame.url.starts_with("https://")
                                || frame.url.starts_with("http://"))
                                && frame_kind(&frame.url).is_none() =>
                        {
                            Ok((index, None, true))
                        }
                        Err(_) => Ok((index, None, false)),
                    }
                });
            }
        }
        let Some(outcome) = active_children.next().await else {
            break;
        };
        let (index, probe, ok_complete) = outcome?;
        child_complete &= ok_complete;
        plain_timeout |= probe.is_none() && ok_complete;
        child_probes[index] = probe;
    }
    complete &= child_complete;
    for (frame, mut probe) in frames.iter().zip(child_probes) {
        if let Some(probe) = probe.as_mut().filter(|p| !p.top) {
            append_probe(
                probe,
                Some(frame.clone()),
                &mut widgets,
                &mut visibility,
                &mut addresses,
            );
        }
        probes.push(probe);
    }
    for (raw, host) in addresses {
        let Some((kind, url)) = frame_kind(&raw) else {
            continue;
        };
        let key = sitekey(kind, &url);
        let mut same: Vec<_> = widgets
            .iter_mut()
            .filter(|w| {
                w.challenge.host_frame == host
                    && (w.challenge.kind == kind
                        || (kind == CaptchaKind::RecaptchaV2
                            && w.challenge.kind == CaptchaKind::RecaptchaV3))
            })
            .collect();
        if !same.is_empty() {
            // A script address names no widget: its key goes only where no other could.
            if let [widget] = same
                .iter_mut()
                .filter(|w| w.challenge.sitekey.is_none())
                .collect::<Vec<_>>()
                .as_mut_slice()
            {
                widget.challenge.sitekey = key;
            }
        } else {
            let mut widget = Widget::new(kind);
            widget.challenge.state = ChallengeState::WidgetOnly;
            widget.challenge.host_frame = host;
            widget.challenge.sitekey = key;
            widgets.push(widget);
        }
    }
    // Cloudflare is challenging the page as a whole: its Turnstile is that wall's own checkbox.
    let full_page = widgets
        .iter()
        .any(|w| w.challenge.kind == CaptchaKind::CloudflareChallenge && !w.marker);
    if full_page {
        widgets.retain(|w| w.challenge.kind != CaptchaKind::Turnstile);
    }
    // A widget whose iframe address names no frame here (the frame tree reports another URL than
    // `iframe.src`) is still frameless for the fallback below.
    let frame_urls: std::collections::HashSet<&str> = frames
        .iter()
        .zip(&probes)
        .filter(|(frame, probe)| !is_top(frame, probe.as_ref()))
        .map(|(frame, probe)| {
            probe
                .as_ref()
                .and_then(|p| p.url.as_deref())
                .unwrap_or(&frame.url)
        })
        .collect();
    for (frame, probe) in frames.iter().zip(&probes) {
        if is_top(frame, probe.as_ref()) {
            continue;
        }
        // Page.getFrameTree omits URL fragments used to identify hCaptcha widgets.
        let frame_url = probe
            .as_ref()
            .and_then(|p| p.url.as_deref())
            .unwrap_or(&frame.url);
        let Some((kind, url)) = frame_kind(frame_url) else {
            continue;
        };
        if url.path().ends_with("/bframe") || (full_page && kind == CaptchaKind::Turnstile) {
            continue;
        }
        let invisible = param(&url, "size").as_deref() == Some("invisible");
        if !invisible
            && frame
                .rect
                .is_some_and(|r| r.width <= 0.0 || r.height <= 0.0)
        {
            continue;
        }
        let owners: Vec<_> = visibility.iter().filter(|v| v.url == frame_url).collect();
        // Iframes that share this address leave which of them this frame is unknown, unless
        // every one is hidden.
        if owners.len() > 1 && (invisible || owners.iter().any(|v| v.visible)) {
            complete = false;
        }
        if !invisible && owners.iter().any(|v| !v.visible) {
            continue;
        }
        let sitekey = sitekey(kind, &url);
        let owner = match owners.as_slice() {
            [owner] => Some(*owner),
            _ => None,
        };
        let host = owner.and_then(|v| v.host_frame.clone());
        let matches_kind = |w: &Widget| matches_kind(kind, w.challenge.kind);
        let index = widgets
            .iter()
            .position(|w| {
                matches_kind(w)
                    && w.challenge.host_frame == host
                    && w.challenge.frame.is_none()
                    && w.frame_url.as_deref() == Some(frame_url)
            })
            .or_else(|| {
                let compatible: Vec<_> = widgets
                    .iter()
                    .enumerate()
                    .filter(|(_, w)| {
                        matches_kind(w)
                            && w.challenge.host_frame == host
                            && w.challenge.frame.is_none()
                            && w.frame_url
                                .as_ref()
                                .is_none_or(|url| !frame_urls.contains(url.as_str()))
                            && (w.challenge.sitekey.is_none() || w.challenge.sitekey == sitekey)
                    })
                    .map(|(index, _)| index)
                    .collect();
                if compatible.len() > 1 {
                    complete = false;
                }
                match compatible.as_slice() {
                    [index] => Some(*index),
                    _ => None,
                }
            });
        let index = index.unwrap_or_else(|| {
            widgets.push(Widget::new(kind));
            widgets.len() - 1
        });
        let widget = &mut widgets[index];
        let w = &mut widget.challenge;
        w.frame = Some(frame.clone());
        w.host_frame = host;
        w.invisible |= invisible;
        w.enterprise |= url.path().contains("/enterprise/");
        w.sitekey = w.sitekey.take().or(sitekey);
        w.action = w
            .action
            .take()
            .or_else(|| param(&url, "sa"))
            .or_else(|| param(&url, "action"));
        w.recaptcha_s = w.recaptcha_s.take().or_else(|| param(&url, "s"));
        w.cdata = w.cdata.take().or_else(|| param(&url, "cData"));
        if w.kind == CaptchaKind::RecaptchaV3 {
            w.state = ChallengeState::WidgetOnly;
        } else if kind == CaptchaKind::RecaptchaV2 {
            if let Some(probe) = probe {
                // Even a checked anchor stays Active: detection identifies widgets rather than
                // judging whether a prior token was accepted, so the flow handles fresh solving.
                if probe.expired {
                    widget.has_response = false;
                } else if probe.checked == Some(true) {
                    widget.has_response = true;
                }
                w.state = if probe.expired {
                    ChallengeState::Active
                } else if w.invisible {
                    ChallengeState::WidgetOnly
                } else if probe.checked.is_some() {
                    ChallengeState::Active
                } else {
                    ChallengeState::Unknown
                };
            }
        } else if kind == CaptchaKind::Hcaptcha && w.state == ChallengeState::WidgetOnly {
            w.state = ChallengeState::Unknown;
        } else if kind == CaptchaKind::Turnstile {
            w.state = ChallengeState::Active;
        } else if matches!(
            kind,
            CaptchaKind::Geetest | CaptchaKind::AwsWaf | CaptchaKind::Arkose
        ) {
            w.state = if owner.is_some_and(|v| v.visible)
                || frame.rect.is_some_and(|r| r.width > 0.0 && r.height > 0.0)
            {
                ChallengeState::Active
            } else {
                ChallengeState::WidgetOnly
            };
        }
    }
    for frame in &frames {
        let Some((CaptchaKind::RecaptchaV2, url)) = frame_kind(&frame.url) else {
            continue;
        };
        if !url.path().ends_with("/bframe") {
            continue;
        }
        let visible = visibility
            .iter()
            .find(|v| v.url == frame.url)
            .map(|v| v.visible);
        if visible.is_none() && frame.rect.is_some_and(|r| r.width > 0.0 && r.height > 0.0) {
            complete = false;
        }
        if visible != Some(true)
            || frame.rect.is_some_and(|r| {
                r.width <= 0.0 || r.height <= 0.0 || r.x + r.width <= 0.0 || r.y + r.height <= 0.0
            })
        {
            continue;
        }
        let sitekey = param(&url, "k");
        let enterprise = url.path().contains("/enterprise/");
        let matches_v2 = |w: &Widget| {
            w.challenge.kind == CaptchaKind::RecaptchaV2
                && (sitekey.is_none() || w.challenge.sitekey == sitekey)
        };
        let matches_v3 = |w: &Widget| {
            w.challenge.kind == CaptchaKind::RecaptchaV3
                && (sitekey.is_none() || w.challenge.sitekey == sitekey)
        };
        if !widgets.iter().any(matches_v2) {
            let v3_indices: Vec<usize> = widgets
                .iter()
                .enumerate()
                .filter_map(|(index, w)| matches_v3(w).then_some(index))
                .collect();
            match v3_indices.as_slice() {
                [index] => {
                    let widget = &mut widgets[*index];
                    widget.challenge.kind = CaptchaKind::RecaptchaV2;
                    widget.challenge.sitekey = widget.challenge.sitekey.take().or(sitekey.clone());
                    widget.challenge.enterprise |= enterprise;
                }
                _ => {
                    if v3_indices.len() > 1 {
                        complete = false;
                    }
                    let mut widget = Widget::new(CaptchaKind::RecaptchaV2);
                    widget.challenge.sitekey = sitekey.clone();
                    widget.challenge.enterprise = enterprise;
                    widgets.push(widget);
                }
            }
        }
        let mut candidates: Vec<_> = widgets.iter_mut().filter(|w| matches_v2(w)).collect();
        if let [widget] = candidates.as_mut_slice() {
            widget.challenge.challenge_frame = Some(frame.clone());
            widget.challenge.enterprise |= enterprise;
            widget.challenge.state = ChallengeState::Active;
        } else {
            complete = false;
        }
    }
    let top = frames
        .iter()
        .zip(&probes)
        .find(|(frame, probe)| is_top(frame, probe.as_ref()))
        .map(|(frame, _)| frame.frame_id.as_str());
    let mut widgets =
        fold_vendor_widgets(widgets, &frames, &parents, top, &visibility, &mut complete);
    // Frame rects are in the top document's viewport, whose own rect is that viewport.
    let viewport = frames
        .iter()
        .zip(&probes)
        .find(|(frame, probe)| is_top(frame, probe.as_ref()))
        .and_then(|(frame, _)| frame.rect);
    one_perimeterx(&mut widgets, viewport);
    // Only now are the widgets in frames and closed shadow roots known, so only here can the
    // marker yield to a CAPTCHA the page actually shows. A provider script that is only loaded
    // (`widget_only`) shows nothing, so the marker's challenge stands beside it.
    if widgets
        .iter()
        .any(|w| !w.marker && w.challenge.state != ChallengeState::WidgetOnly)
    {
        widgets.retain(|w| !w.marker);
    }
    // Ordering hint only, never a verdict or state: an unanswered Active widget must come before
    // an Active widget that already holds a response so a second, unanswered widget does not hide
    // behind an answered one. Non-Active entries stay in place, and a lone widget holding a
    // response remains Active and first.
    let active_indices: Vec<usize> = widgets
        .iter()
        .enumerate()
        .filter_map(|(index, widget)| {
            (widget.challenge.state == ChallengeState::Active).then_some(index)
        })
        .collect();
    if active_indices.len() > 1 {
        let mut active_widgets: Vec<Widget> = active_indices
            .iter()
            .rev()
            .map(|&index| widgets.remove(index))
            .collect();
        active_widgets.reverse();
        active_widgets.sort_by_key(|widget| widget.has_response);
        for (index, widget) in active_indices.into_iter().zip(active_widgets) {
            widgets.insert(index, widget);
        }
    }
    // A page showing no CAPTCHA Neo knows is never called clear while a frame went unread: the
    // slow frame may be a check Neo cannot name (DataDome's, for one).
    if plain_timeout && widgets.is_empty() {
        complete = false;
    }
    Ok((widgets, complete))
}

/// `PerimeterX`'s frame over the page and the `#px-captcha` inside it are one challenge, and the
/// top document's mark is scanned first, so the first one stands. A `#px-captcha` inside a frame
/// blocks the page only while that frame's box is on the top `viewport`: the frame can wait
/// hidden (`display: none` gives it no box) or off-screen, and its document still reads the
/// challenge as shown, since it sees only its own viewport. Counting such a frame would refuse a
/// solve the page does not need, before any widget the page shows.
fn one_perimeterx(widgets: &mut Vec<Widget>, viewport: Option<Rect>) {
    let on_screen = |rect: Rect| {
        rect.width > 0.0
            && rect.height > 0.0
            && viewport.is_none_or(|view| {
                rect.x < view.x + view.width
                    && rect.y < view.y + view.height
                    && rect.x + rect.width > view.x
                    && rect.y + rect.height > view.y
            })
    };
    let mut seen = false;
    widgets.retain(|w| {
        let challenge = &w.challenge;
        if challenge.kind != CaptchaKind::PerimeterX {
            return true;
        }
        let shown = challenge
            .host_frame
            .as_ref()
            .is_none_or(|frame| frame.rect.is_some_and(on_screen));
        shown && !std::mem::replace(&mut seen, true)
    });
}

fn vendor_owner(
    source: &FrameRef,
    frames: &[FrameRef],
    parents: &std::collections::HashMap<String, String>,
    top: Option<&str>,
    complete: &mut bool,
) -> (Option<FrameRef>, Option<FrameRef>) {
    let mut current = Some(source);
    let mut outer = None;
    let mut seen = std::collections::HashSet::new();
    while let Some(frame) = current {
        if Some(frame.frame_id.as_str()) == top {
            return (None, outer);
        }
        if !seen.insert(frame.frame_id.as_str()) {
            *complete = false;
            break;
        }
        if frame_kind(&frame.url).is_none() {
            return (Some(frame.clone()), outer);
        }
        outer = Some(frame.clone());
        current = parents
            .get(&frame.frame_id)
            .and_then(|id| frames.iter().find(|f| &f.frame_id == id));
    }
    (None, outer)
}

fn fold_vendor_widgets(
    widgets: Vec<Widget>,
    frames: &[FrameRef],
    parents: &std::collections::HashMap<String, String>,
    top: Option<&str>,
    visibility: &[Visibility],
    complete: &mut bool,
) -> Vec<Widget> {
    let mut folded: Vec<Widget> = Vec::new();
    let mut inferred = Vec::new();
    for mut widget in widgets {
        let w = &mut widget.challenge;
        if let Some(source) = w
            .frame
            .as_ref()
            .or(w.challenge_frame.as_ref())
            .or(w.host_frame.as_ref())
        {
            let (host, outer) = vendor_owner(source, frames, parents, top, complete);
            w.host_frame = host;
            if let Some(outer) = outer {
                if let Some((kind, _)) = frame_kind(&outer.url)
                    && !(kind == CaptchaKind::RecaptchaV2 && w.kind == CaptchaKind::RecaptchaV3)
                {
                    w.kind = kind;
                }
                if w.challenge_frame.is_none()
                    && (outer
                        .rect
                        .is_some_and(|r| r.width <= 0.0 || r.height <= 0.0)
                        || visibility.iter().any(|v| v.url == outer.url && !v.visible))
                {
                    w.state = ChallengeState::WidgetOnly;
                }
                w.frame = Some(outer);
            }
        }
        if widget.inferred && w.frame.is_none() {
            inferred.push(widget);
            continue;
        }
        let existing = folded.iter_mut().find(|other| {
            let a = &other.challenge;
            a.kind == w.kind
                && a.host_frame == w.host_frame
                && w.frame.as_ref().is_some_and(|f| {
                    a.frame.as_ref().is_some_and(|o| o.frame_id == f.frame_id)
                        || a.challenge_frame
                            .as_ref()
                            .is_some_and(|o| o.frame_id == f.frame_id)
                })
        });
        if let Some(existing) = existing {
            existing.merge(widget);
        } else {
            folded.push(widget);
        }
    }
    for widget in inferred {
        let w = &widget.challenge;
        let candidates: Vec<_> = folded
            .iter_mut()
            .filter(|other| {
                let a = &other.challenge;
                a.kind == w.kind
                    && a.host_frame == w.host_frame
                    && (a.sitekey.is_none() || w.sitekey.is_none() || a.sitekey == w.sitekey)
            })
            .collect();
        if candidates.is_empty() {
            folded.push(widget);
        } else {
            for candidate in candidates {
                candidate.merge(Widget {
                    challenge: widget.challenge.clone(),
                    frame_url: widget.frame_url.clone(),
                    frame_urls: vec![],
                    inferred: true,
                    marker: widget.marker,
                    has_response: widget.has_response,
                });
            }
        }
    }
    folded
}

fn append_probe(
    probe: &mut Probe,
    host: Option<FrameRef>,
    widgets: &mut Vec<Widget>,
    visibility: &mut Vec<Visibility>,
    addresses: &mut Vec<(String, Option<FrameRef>)>,
) {
    for mut widget in probe.widgets.drain(..) {
        widget.challenge.host_frame = host.clone();
        if let Some(existing) = widgets.iter_mut().find(|w| {
            w.challenge.kind == widget.challenge.kind
                && w.challenge.host_frame == host
                && (w.inferred
                    || widget.inferred
                    || (w.frame_url.is_some() && w.frame_url == widget.frame_url))
        }) {
            existing.merge(widget);
        } else {
            widgets.push(widget);
        }
    }
    for frame in &mut probe.frames {
        frame.host_frame = host.clone();
    }
    visibility.append(&mut probe.frames);
    addresses.extend(probe.addresses.drain(..).map(|url| (url, host.clone())));
}

fn sitekey(kind: CaptchaKind, url: &Url) -> Option<String> {
    param(url, "k")
        .or_else(|| param(url, "sitekey"))
        .or_else(|| match kind {
            CaptchaKind::Geetest => param(url, "captcha_id").or_else(|| param(url, "gt")),
            CaptchaKind::AwsWaf => param(url, "apiKey"),
            CaptchaKind::Arkose => url
                .path()
                .strip_prefix("/v2/")?
                .strip_suffix("/api.js")
                .filter(|s| !s.is_empty() && !s.contains('/'))
                .map(str::to_owned),
            _ => None,
        })
        .or_else(|| {
            url.path_segments()?
                .find(|s| s.starts_with("0x") || (s.starts_with(['1', '2', '3']) && s.len() == 24))
                .map(str::to_owned)
        })
}

fn param(url: &Url, key: &str) -> Option<String> {
    url.query_pairs()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
}

fn frame_kind(raw: &str) -> Option<(CaptchaKind, Url)> {
    let url = Url::parse(raw).ok()?;
    let host = url.host_str()?;
    let domain = |name: &str| {
        host == name
            || host
                .strip_suffix(name)
                .is_some_and(|prefix| prefix.ends_with('.'))
    };
    let kind = if (domain("google.com") || domain("recaptcha.net"))
        && [
            "/recaptcha/api2/anchor",
            "/recaptcha/enterprise/anchor",
            "/recaptcha/api2/bframe",
            "/recaptcha/enterprise/bframe",
        ]
        .contains(&url.path())
    {
        CaptchaKind::RecaptchaV2
    } else if host == "challenges.cloudflare.com" {
        CaptchaKind::Turnstile
    } else if domain("hcaptcha.com") {
        CaptchaKind::Hcaptcha
    } else if domain("geetest.com") || domain("geevisit.com") {
        CaptchaKind::Geetest
    } else if domain("awswaf.com") {
        CaptchaKind::AwsWaf
    } else if domain("arkoselabs.com") || domain("arkoselabs.cn") || domain("funcaptcha.com") {
        CaptchaKind::Arkose
    } else {
        return None;
    };
    Some((kind, url))
}

#[cfg(test)]
mod tests {
    use std::{collections::VecDeque, sync::Mutex};

    use serde_json::{Value, json};

    use super::*;
    use crate::{
        page::FrameList,
        types::{CaptchaKind, ChallengeState, DocumentId, FrameRef, Rect, ScanOutcome},
    };

    struct FakePage {
        main: Mutex<VecDeque<Value>>,
        frames: Vec<FrameRef>,
        frames_complete: bool,
        frames_error: Option<PageError>,
        frame_result: Result<Value, PageError>,
        documents: Mutex<VecDeque<DocumentId>>,
        frame_delay: Duration,
        scripts: Mutex<Vec<String>>,
        dom_calls: Mutex<Vec<(Option<String>, String)>>,
        vendor: Result<Value, PageError>,
        gates: std::collections::HashMap<String, Result<Value, PageError>>,
        gate_calls: Mutex<Vec<String>>,
        parent_ids: std::collections::HashMap<String, String>,
        frame_results: std::collections::HashMap<String, Value>,
        frame_delays: std::collections::HashMap<String, Duration>,
    }

    fn document(loader: &str) -> DocumentId {
        DocumentId {
            url: "https://fixture.test/".into(),
            loader_id: loader.into(),
        }
    }

    fn probe(widgets: Value) -> Value {
        json!({"widgets": widgets, "frames": [], "checked": null, "expired": false, "complete": true})
    }

    fn widget(kind: &str, state: &str) -> Value {
        json!({"kind": kind, "state": state, "invisible": false, "enterprise": false})
    }

    fn frame(id: &str, url: &str) -> FrameRef {
        FrameRef {
            frame_id: id.into(),
            url: url.into(),
            rect: Some(Rect {
                x: 20.0,
                y: 30.0,
                width: 300.0,
                height: 78.0,
            }),
        }
    }

    impl FakePage {
        fn new(widgets: Value) -> Self {
            Self {
                main: Mutex::new(VecDeque::from([probe(widgets)])),
                frames: vec![],
                frames_complete: true,
                frames_error: None,
                frame_result: Ok(probe(json!([]))),
                documents: Mutex::new(VecDeque::from([document("a")])),
                frame_delay: Duration::ZERO,
                scripts: Mutex::new(vec![]),
                dom_calls: Mutex::new(vec![]),
                vendor: Ok(json!({"complete": true})),
                gates: Default::default(),
                gate_calls: Mutex::new(vec![]),
                parent_ids: Default::default(),
                frame_results: Default::default(),
                frame_delays: Default::default(),
            }
        }

        fn recaptcha(checked: bool) -> Self {
            let mut page = Self::new(json!([widget("recaptcha_v2", "unknown")]));
            page.frames.push(frame(
                "anchor",
                "https://www.google.com/recaptcha/api2/anchor?k=key&sa=login",
            ));
            page.frame_result = Ok(
                json!({"widgets":[], "frames":[], "checked":checked, "expired":false, "complete":true}),
            );
            page
        }
    }

    impl CaptchaPage for FakePage {
        async fn eval_main(&self, expression: &str) -> Result<Value, PageError> {
            assert!(expression.contains("captcha:vendor"));
            self.scripts
                .lock()
                .map_err(|e| PageError::Browser(e.to_string()))?
                .push(expression.into());
            self.vendor.clone()
        }

        async fn scan_dom(
            &self,
            frame: Option<&FrameRef>,
            function: &str,
        ) -> Result<Value, PageError> {
            assert!(function.contains("captcha:dom"));
            self.scripts
                .lock()
                .map_err(|e| PageError::Browser(e.to_string()))?
                .push(function.into());
            self.dom_calls
                .lock()
                .map_err(|e| PageError::Browser(e.to_string()))?
                .push((frame.map(|f| f.frame_id.clone()), function.into()));
            if let Some(frame) = frame {
                if let Some(delay) = self.frame_delays.get(&frame.frame_id).copied() {
                    tokio::time::sleep(delay).await;
                }
                return self
                    .frame_results
                    .get(&frame.frame_id)
                    .cloned()
                    .map_or_else(|| self.frame_result.clone(), Ok);
            }
            let mut values = self
                .main
                .lock()
                .map_err(|e| PageError::Browser(e.to_string()))?;
            Ok(if values.len() > 1 {
                values.pop_front()
            } else {
                values.front().cloned()
            }
            .unwrap_or(Value::Null))
        }

        async fn frames(&self) -> Result<Vec<FrameRef>, PageError> {
            tokio::time::sleep(self.frame_delay).await;
            if let Some(error) = &self.frames_error {
                return Err(error.clone());
            }
            Ok(self.frames.clone())
        }

        async fn scan_frames(&self, _budget: Option<Duration>) -> Result<FrameList, PageError> {
            Ok(FrameList {
                frames: self.frames().await?,
                complete: self.frames_complete,
            })
        }

        async fn frame_parent_ids(
            &self,
        ) -> Result<std::collections::HashMap<String, String>, PageError> {
            Ok(self.parent_ids.clone())
        }

        async fn eval_in_frame(
            &self,
            _frame: &FrameRef,
            _expression: &str,
        ) -> Result<Value, PageError> {
            panic!("detection scans frames through scan_dom")
        }

        async fn eval_in_frame_main(
            &self,
            frame: &FrameRef,
            expression: &str,
        ) -> Result<Value, PageError> {
            assert!(expression.contains("captcha:gate"));
            self.scripts
                .lock()
                .map_err(|e| PageError::Browser(e.to_string()))?
                .push(expression.into());
            self.gate_calls
                .lock()
                .map_err(|e| PageError::Browser(e.to_string()))?
                .push(frame.frame_id.clone());
            self.gates
                .get(&frame.frame_id)
                .cloned()
                .unwrap_or_else(|| Err(PageError::Browser("no gate".into())))
        }

        async fn document(&self) -> Result<DocumentId, PageError> {
            let mut values = self
                .documents
                .lock()
                .map_err(|e| PageError::Browser(e.to_string()))?;
            if values.len() > 1 {
                values.pop_front()
            } else {
                values.front().cloned()
            }
            .ok_or(PageError::Closed)
        }

        async fn click_at(&self, _x: f64, _y: f64) -> Result<(), PageError> {
            panic!("detection clicked")
        }
        async fn screenshot_clip(&self, _rect: Rect) -> Result<String, PageError> {
            panic!("detection captured an image")
        }
        async fn query_rect_in_frame(
            &self,
            _frame: &FrameRef,
            _selector: &str,
        ) -> Result<Option<Rect>, PageError> {
            panic!("detection used non-scan operations")
        }
    }

    async fn scan(page: &FakePage) -> Result<Detection, PageError> {
        detect(page, Duration::from_secs(2)).await
    }

    #[tokio::test]
    async fn tests_that_closed_shadow_widgets_keep_their_host_frame() -> Result<(), PageError> {
        for kind in ["geetest", "aws_waf", "arkose"] {
            let mut page = FakePage::new(json!([]));
            let host = frame("host", "https://fixture.test/child");
            page.frames.push(host.clone());
            page.frame_result = Ok(probe(json!([widget(kind, "active")])));
            let result = scan(&page).await?;
            assert!(result.complete);
            assert_eq!(result.challenges.len(), 1);
            assert_eq!(result.challenges[0].kind.as_str(), kind);
            assert_eq!(result.challenges[0].state, ChallengeState::Active);
            assert_eq!(result.challenges[0].host_frame, Some(host));
            assert!(result.challenges[0].frame.is_none());
        }
        Ok(())
    }

    /// `PerimeterX`'s frame over the page and the `#px-captcha` inside it are one challenge, the
    /// top document's.
    #[tokio::test]
    async fn tests_that_perimeterx_in_its_frame_and_over_the_page_is_one_challenge()
    -> Result<(), PageError> {
        let mut page = FakePage::new(json!([widget("perimeterx", "active")]));
        page.frames
            .push(frame("modal", "https://fixture.test/product"));
        page.frame_result = Ok(probe(json!([widget("perimeterx", "active")])));
        let result = scan(&page).await?;
        assert!(result.complete);
        assert_eq!(result.outcome, ScanOutcome::Detected);
        assert_eq!(result.challenges.len(), 1);
        assert_eq!(result.challenges[0].kind, CaptchaKind::PerimeterX);
        assert_eq!(result.challenges[0].state, ChallengeState::Active);
        assert_eq!(result.challenges[0].host_frame, None);
        Ok(())
    }

    /// A `#px-captcha` found only inside a frame counts while that frame shows a box, and not
    /// when the frame has none (it waits `display: none` until it challenges).
    #[tokio::test]
    async fn tests_that_perimeterx_in_a_frame_counts_only_while_the_frame_shows()
    -> Result<(), PageError> {
        for (rect, challenges) in [
            (
                Some(Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 1040.0,
                    height: 819.0,
                }),
                1,
            ),
            (None, 0),
            (
                Some(Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 0.0,
                    height: 0.0,
                }),
                0,
            ),
        ] {
            let mut page = FakePage::new(json!([]));
            let mut modal = frame("modal", "https://fixture.test/product");
            modal.rect = rect;
            page.frames.push(modal.clone());
            page.frame_result = Ok(probe(json!([widget("perimeterx", "active")])));
            let result = scan(&page).await?;
            assert!(result.complete);
            assert_eq!(result.challenges.len(), challenges, "{rect:?}");
            if let Some(challenge) = result.challenges.first() {
                assert_eq!(challenge.kind, CaptchaKind::PerimeterX);
                assert_eq!(challenge.host_frame, Some(modal));
            } else {
                assert_eq!(result.outcome, ScanOutcome::None);
            }
        }
        Ok(())
    }

    /// A frame wholly off the top viewport blocks nothing, though its own document reads its
    /// `#px-captcha` as shown; one that overlaps the viewport counts.
    #[tokio::test]
    async fn tests_that_perimeterx_in_a_frame_off_the_viewport_counts_nothing()
    -> Result<(), PageError> {
        let viewport = Rect {
            x: 0.0,
            y: 0.0,
            width: 1280.0,
            height: 800.0,
        };
        for (x, challenges) in [(-3000.0, 0), (1280.0, 0), (-500.0, 1)] {
            let mut page = FakePage::new(json!([]));
            page.main = Mutex::new(VecDeque::from([json!({
                "widgets": [], "frames": [], "checked": null, "expired": false,
                "complete": true, "url": "https://fixture.test/", "top": true
            })]));
            let mut top = frame("top", "https://fixture.test/");
            top.rect = Some(viewport);
            let mut modal = frame("modal", "https://fixture.test/product");
            modal.rect = Some(Rect {
                x,
                y: 0.0,
                width: 1040.0,
                height: 819.0,
            });
            page.frames = vec![top, modal];
            page.frame_result = Ok(probe(json!([widget("perimeterx", "active")])));
            let result = scan(&page).await?;
            assert!(result.complete, "{x}");
            assert_eq!(result.challenges.len(), challenges, "{x}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_visible_child_widgets_keep_their_host_frame() -> Result<(), PageError> {
        let mut page = FakePage::new(json!([]));
        let host = frame("host", "https://fixture.test/child");
        page.frames.push(host.clone());
        page.frame_result = Ok(probe(json!([widget("geetest", "active")])));
        let result = scan(&page).await?;
        assert_eq!(result.challenges.len(), 1);
        assert_eq!(result.challenges[0].state, ChallengeState::Active);
        assert_eq!(result.challenges[0].host_frame, Some(host));
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_failed_child_dom_scans_are_incomplete_or_propagate() -> Result<(), PageError>
    {
        for error in [
            PageError::Timeout,
            PageError::Closed,
            PageError::Cancelled,
            PageError::Browser("miss".into()),
        ] {
            let mut page = FakePage::new(json!([widget("geetest", "active")]));
            page.frames
                .push(frame("host", "https://fixture.test/child"));
            page.frame_result = Err(error.clone());
            match scan(&page).await {
                Ok(result) => {
                    assert!(!matches!(error, PageError::Closed | PageError::Cancelled));
                    // A plain frame that only ran out of time is not a CAPTCHA host's: the
                    // scan stays complete. Any other failure leaves it incomplete.
                    assert_eq!(result.complete, error == PageError::Timeout);
                    assert_eq!(result.challenges[0].state, ChallengeState::Active);
                }
                Err(found) => {
                    assert!(matches!(error, PageError::Closed | PageError::Cancelled));
                    assert_eq!(found, error);
                }
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_vendor_settings_reach_only_the_top_document_scan() -> Result<(), PageError>
    {
        let mut page = FakePage::new(json!([]));
        page.vendor = Ok(
            json!({"complete": true, "awsKey": "vendor-key-7f3", "clients": [
                {"id": 0, "sitekey": "client-key", "nodes": 2}
            ]}),
        );
        page.frames
            .push(frame("host", "https://fixture.test/child"));
        scan(&page).await?;
        let calls = page
            .dom_calls
            .lock()
            .map_err(|e| PageError::Browser(e.to_string()))?
            .clone();
        assert_eq!(calls.len(), 2);
        let (top, child) = (&calls[0], &calls[1]);
        assert_eq!(top.0, None);
        assert!(top.1.contains("vendor-key-7f3") && top.1.contains("client-key"));
        assert!(top.1.contains("configs"), "the top scan joins the clients");
        assert_eq!(child.0.as_deref(), Some("host"));
        assert!(child.1.contains("const vendor = null;"));
        assert!(!child.1.contains("vendor-key-7f3") && !child.1.contains("configs"));
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_a_failed_vendor_read_still_scans_the_dom() -> Result<(), PageError> {
        for vendor in [
            Err(PageError::Browser("main world refused".into())),
            Ok(json!("not settings")),
            Ok(json!({"complete": false})),
        ] {
            let mut page = FakePage::new(json!([widget("turnstile", "active")]));
            page.vendor = vendor;
            let result = scan(&page).await?;
            assert!(!result.complete);
            assert_eq!(result.challenges.len(), 1);
            assert_eq!(result.challenges[0].kind, CaptchaKind::Turnstile);
            let calls = page
                .dom_calls
                .lock()
                .map_err(|e| PageError::Browser(e.to_string()))?
                .clone();
            assert!(calls[0].1.contains("const vendor = {"));
        }
        let mut page = FakePage::new(json!([]));
        page.vendor = Err(PageError::Closed);
        assert_eq!(scan(&page).await.err(), Some(PageError::Closed));
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_child_candidates_need_that_childs_gate() -> Result<(), PageError> {
        let host = frame("host", "https://fixture.test/child");
        let mut candidate = widget("aws_waf", "active");
        candidate["candidate"] = json!(true);
        for (gate, found, complete) in [
            (
                Some(Ok(json!({"goku": true, "awsKey": "child-key"}))),
                true,
                true,
            ),
            (
                Some(Ok(json!({"goku": false, "awsKey": "unused"}))),
                false,
                true,
            ),
            (Some(Err(PageError::Browser("gate".into()))), false, false),
            (None, false, true),
        ] {
            let mut page = FakePage::new(json!([]));
            page.frames.push(host.clone());
            let mut child = probe(json!([]));
            if let Some(gate) = gate {
                child["candidates"] = json!([candidate]);
                page.gates.insert("host".into(), gate);
            }
            page.frame_result = Ok(child);
            let result = scan(&page).await?;
            assert_eq!(result.complete, complete);
            assert_eq!(result.challenges.len(), usize::from(found));
            if found {
                let gate = &result.challenges[0];
                assert_eq!(gate.kind, CaptchaKind::AwsWaf);
                assert_eq!(gate.state, ChallengeState::Active);
                assert_eq!(gate.sitekey.as_deref(), Some("child-key"));
                assert_eq!(gate.host_frame, Some(host.clone()));
            }
            let gated = page
                .gate_calls
                .lock()
                .map_err(|e| PageError::Browser(e.to_string()))?
                .len();
            assert_eq!(gated, usize::from(page.gates.contains_key("host")));
        }
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_one_frame_is_not_guessed_between_two_frameless_widgets()
    -> Result<(), PageError> {
        let mut page = FakePage::recaptcha(false);
        page.main = Mutex::new(VecDeque::from([probe(json!([
            widget("recaptcha_v2", "unknown"),
            widget("recaptcha_v2", "unknown")
        ]))]));
        let result = scan(&page).await?;
        assert!(!result.complete);
        assert_eq!(result.challenges.len(), 3);
        assert_eq!(
            result
                .challenges
                .iter()
                .filter(|c| c.frame.is_some())
                .count(),
            1
        );
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_a_turnstile_widget_keeps_a_frame_reported_under_another_url()
    -> Result<(), PageError> {
        let mut info = widget("turnstile", "unknown");
        info["frameUrls"] = json!([
            "https://challenges.cloudflare.com/cdn-cgi/challenge-platform/h/g/turnstile/f/av0/rch/a1/1x00000000000000000000AA/auto/fbE/new/normal"
        ]);
        let mut page = FakePage::new(json!([info]));
        page.frames.push(frame(
            "widget",
            "https://challenges.cloudflare.com/cdn-cgi/challenge-platform/h/g/turnstile/if/ov2/av0/rcv/a1/1x00000000000000000000AA/dark/fbE/new/normal",
        ));
        let result = scan(&page).await?;
        assert!(result.complete);
        assert_eq!(result.challenges.len(), 1, "{:?}", result.challenges);
        assert_eq!(result.challenges[0].state, ChallengeState::Active);
        assert_eq!(
            result.challenges[0]
                .frame
                .as_ref()
                .map(|f| f.frame_id.as_str()),
            Some("widget")
        );
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_a_widget_takes_the_owned_frame_of_its_own_kind() -> Result<(), PageError> {
        let hcaptcha = "https://newassets.hcaptcha.com/captcha/v1/hcaptcha.html#frame=checkbox";
        let anchor = "https://www.google.com/recaptcha/api2/anchor?k=key&cb=own";
        let mut info = widget("recaptcha_v2", "unknown");
        info["frameUrls"] = json!([hcaptcha, anchor]);
        let mut page = FakePage::new(json!([info, widget("recaptcha_v2", "unknown")]));
        page.frames.push(frame("anchor", anchor));
        page.frame_result = Ok(
            json!({"widgets":[], "frames":[], "checked":false, "expired":false, "complete":true}),
        );
        let result = scan(&page).await?;
        assert!(
            result.complete,
            "the owned anchor is an exact match, not a guess"
        );
        assert_eq!(result.challenges.len(), 2);
        assert_eq!(
            result.challenges[0]
                .frame
                .as_ref()
                .map(|f| f.frame_id.as_str()),
            Some("anchor")
        );
        assert!(result.challenges[1].frame.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_two_visibility_entries_for_one_url_are_incomplete() -> Result<(), PageError>
    {
        let mut page = FakePage::recaptcha(false);
        let url = page.frames[0].url.clone();
        let mut info = widget("recaptcha_v2", "unknown");
        info["frameUrls"] = json!([url]);
        let mut main = probe(json!([info]));
        main["frames"] = json!([{"url": url, "visible": true}, {"url": url, "visible": true}]);
        page.main = Mutex::new(VecDeque::from([main]));
        let result = scan(&page).await?;
        assert!(!result.complete);
        assert_eq!(result.challenges.len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_a_hidden_twin_cannot_hide_a_shown_frame() -> Result<(), PageError> {
        let url = "https://challenges.cloudflare.com/cdn-cgi/challenge-platform/h/g/turnstile/if/ov2/av0/rcv/id/1x00000000000000000000AA/light/normal";
        // Two frames at one address. With one iframe shown, which frame is the shown one is
        // unknown; with both hidden, neither is a widget and nothing is unknown.
        for (shown, outcome) in [(true, ScanOutcome::Unknown), (false, ScanOutcome::None)] {
            let mut page = FakePage::new(json!([]));
            page.frames.extend([frame("a", url), frame("b", url)]);
            let mut main = probe(json!([]));
            main["frames"] =
                json!([{"url": url, "visible": false}, {"url": url, "visible": shown}]);
            page.main = Mutex::new(VecDeque::from([main]));
            let result = scan(&page).await?;
            assert_eq!(result.outcome, outcome, "second iframe shown: {shown}");
            assert_eq!(result.complete, !shown);
            assert!(result.challenges.is_empty(), "{:?}", result.challenges);
        }
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_loaded_vendor_addresses_are_not_blocking() -> anyhow::Result<()> {
        use crate::{
            CaptchaSolver, LiveDriver,
            config::CaptchaConfig,
            events::CaptchaEventBus,
            providers::ProviderChain,
            types::{SolveReason, SolveStatus},
        };
        use browseros_core::PageId;
        use tokio_util::sync::CancellationToken;

        for (address, kind, key) in [
            (
                "https://static.geetest.com/v4/gt4.js?captcha_id=gt-key",
                CaptchaKind::Geetest,
                Some("gt-key"),
            ),
            (
                "https://static.geevisit.com/gt.js?gt=v3-key",
                CaptchaKind::Geetest,
                Some("v3-key"),
            ),
            (
                "https://a.token.awswaf.com/challenge.js",
                CaptchaKind::AwsWaf,
                None,
            ),
            (
                "https://client-api.arkoselabs.com/v2/pk-key/api.js",
                CaptchaKind::Arkose,
                Some("pk-key"),
            ),
            (
                "https://client-api.arkoselabs.cn/v2/cn-key/api.js",
                CaptchaKind::Arkose,
                Some("cn-key"),
            ),
            (
                "https://funcaptcha.com/fc/api.js",
                CaptchaKind::Arkose,
                None,
            ),
        ] {
            let page = FakePage::new(json!([]));
            let mut loaded = probe(json!([]));
            loaded["addresses"] = json!([address]);
            *page.main.lock().map_err(|e| anyhow::anyhow!("{e}"))? = VecDeque::from([loaded]);
            let result = scan(&page).await?;
            assert_eq!(result.challenges.len(), 1, "{address}");
            assert_eq!(result.challenges[0].kind, kind);
            assert_eq!(result.challenges[0].state, ChallengeState::WidgetOnly);
            assert_eq!(result.challenges[0].sitekey.as_deref(), key);
            let service = CaptchaSolver {
                providers: ProviderChain::new(&CaptchaConfig::default()),
                reservations: Default::default(),
                events: CaptchaEventBus::new(),
                forced_method: None,
            };
            let outcome = service
                .solve_with(
                    &page,
                    PageId(1),
                    CancellationToken::new(),
                    false,
                    Instant::now() + Duration::from_secs(2),
                    &LiveDriver,
                )
                .await
                .map_err(|e| anyhow::anyhow!("{e:?}"))?;
            assert_eq!(outcome.status, SolveStatus::AlreadyClear);
            assert_eq!(outcome.reason, SolveReason::NotBlocking);
            assert_eq!(outcome.paid_tasks, 0);
        }
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_loaded_addresses_enrich_widgets_without_duplicates() -> Result<(), PageError>
    {
        let mut page = FakePage::new(json!([]));
        let host = frame("host", "https://fixture.test/child");
        page.frames.push(host.clone());
        let mut loaded = probe(json!([widget("arkose", "active")]));
        loaded["addresses"] = json!(["https://client-api.arkoselabs.com/v2/public-key/api.js"]);
        page.frame_result = Ok(loaded);
        let result = scan(&page).await?;
        assert_eq!(result.challenges.len(), 1);
        assert_eq!(result.challenges[0].state, ChallengeState::Active);
        assert_eq!(result.challenges[0].sitekey.as_deref(), Some("public-key"));
        assert_eq!(result.challenges[0].host_frame, Some(host));
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_loaded_anchor_addresses_do_not_duplicate_v3_widgets()
    -> Result<(), PageError> {
        let mut page = FakePage::recaptcha(false);
        page.frames[0].url.push_str("&size=invisible");
        let mut badge = widget("recaptcha_v3", "widget_only");
        badge["sitekey"] = json!("key");
        let mut main = probe(json!([badge]));
        main["addresses"] = json!([page.frames[0].url]);
        page.main = Mutex::new(VecDeque::from([main]));
        let result = scan(&page).await?;
        assert_eq!(result.challenges.len(), 1);
        assert_eq!(result.challenges[0].kind, CaptchaKind::RecaptchaV3);
        assert_eq!(result.challenges[0].state, ChallengeState::WidgetOnly);
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_a_visible_hcaptcha_overrides_script_only_state() -> Result<(), PageError> {
        let mut page = FakePage::new(json!([]));
        let mut main = probe(json!([]));
        main["addresses"] = json!(["https://js.hcaptcha.com/1/api.js"]);
        page.main = Mutex::new(VecDeque::from([main]));
        page.frames.push(frame(
            "h",
            "https://newassets.hcaptcha.com/captcha/v1/test/hcaptcha.html#sitekey=key",
        ));
        let result = scan(&page).await?;
        assert_eq!(result.challenges.len(), 1);
        assert_eq!(result.challenges[0].kind, CaptchaKind::Hcaptcha);
        assert_eq!(result.challenges[0].state, ChallengeState::Unknown);
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_nested_vendor_findings_fold_into_the_outer_widget() -> Result<(), PageError>
    {
        for (kind, url) in [
            (
                "arkose",
                "https://client-api.arkoselabs.com/v2/enforcement.html",
            ),
            ("geetest", "https://gcaptcha4.geetest.com/load"),
            ("aws_waf", "https://a.captcha.awswaf.com/widget"),
            (
                "hcaptcha",
                "https://newassets.hcaptcha.com/captcha/v1/hcaptcha.html",
            ),
            (
                "recaptcha_v2",
                "https://www.google.com/recaptcha/api2/anchor?k=key",
            ),
            (
                "turnstile",
                "https://challenges.cloudflare.com/widget?sitekey=key",
            ),
        ] {
            for child_host in [false, true] {
                let mut page = FakePage::new(json!([]));
                let outer = frame("outer", url);
                let inner = frame("inner", &format!("{url}#inner"));
                let host = frame("host", "https://fixture.test/child");
                if child_host {
                    page.frames.push(host.clone());
                    page.parent_ids.insert("outer".into(), "host".into());
                }
                page.frames.extend([outer.clone(), inner.clone()]);
                page.parent_ids.insert("inner".into(), "outer".into());
                for f in [&outer, &inner] {
                    let mut p = probe(json!([widget(kind, "active")]));
                    p["checked"] = json!(false);
                    p["addresses"] = json!([url]);
                    page.frame_results.insert(f.frame_id.clone(), p);
                }
                let result = scan(&page).await?;
                assert_eq!(
                    result.challenges.len(),
                    1,
                    "{kind}, child host {child_host}: {:?}",
                    result.challenges
                );
                let challenge = &result.challenges[0];
                assert_eq!(challenge.kind.as_str(), kind);
                assert_eq!(challenge.state, ChallengeState::Active);
                assert_eq!(
                    challenge.frame.as_ref().map(|f| &f.frame_id),
                    Some(&outer.frame_id)
                );
                assert_eq!(challenge.host_frame, child_host.then_some(host));
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_separate_vendor_widgets_are_not_folded_together() -> Result<(), PageError> {
        let mut page = FakePage::new(json!([]));
        for index in 0..2 {
            let outer = frame(
                &format!("outer-{index}"),
                &format!("https://client-api.arkoselabs.com/widget/{index}"),
            );
            let inner = frame(
                &format!("inner-{index}"),
                &format!("https://client-api.arkoselabs.com/game/{index}"),
            );
            page.parent_ids
                .insert(inner.frame_id.clone(), outer.frame_id.clone());
            page.frame_results.insert(
                inner.frame_id.clone(),
                probe(json!([widget("arkose", "active")])),
            );
            page.frames.extend([outer, inner]);
        }
        let result = scan(&page).await?;
        assert_eq!(result.challenges.len(), 2);
        assert!(result.challenges.iter().all(|c| {
            c.host_frame.is_none()
                && c.frame
                    .as_ref()
                    .is_some_and(|f| f.frame_id.starts_with("outer-"))
        }));
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_a_vendor_demo_top_document_is_not_an_iframe() -> Result<(), PageError> {
        let mut page = FakePage::new(json!([]));
        let top = frame("top", "https://demo.arkoselabs.com/?key=test");
        let outer = frame(
            "outer",
            "https://client-api.arkoselabs.com/v2/enforcement.html",
        );
        let inner = frame("inner", "https://client-api.arkoselabs.com/game");
        let mut main = probe(json!([]));
        main["url"] = json!(top.url);
        main["addresses"] = json!(["https://client-api.arkoselabs.com/v2/key/api.js"]);
        page.main = Mutex::new(VecDeque::from([main.clone()]));
        main["top"] = json!(true);
        page.frame_results.insert("top".into(), main);
        for f in [&outer, &inner] {
            page.frame_results.insert(
                f.frame_id.clone(),
                probe(json!([widget("arkose", "active")])),
            );
        }
        page.parent_ids.insert("outer".into(), "top".into());
        page.parent_ids.insert("inner".into(), "outer".into());
        page.frames = vec![top, outer.clone(), inner];
        let result = scan(&page).await?;
        assert_eq!(result.challenges.len(), 1);
        assert_eq!(result.challenges[0].frame, Some(outer));
        assert!(result.challenges[0].host_frame.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_a_complete_blank_scan_returns_none() -> Result<(), PageError> {
        let result = scan(&FakePage::new(json!([]))).await?;
        assert_eq!(result.outcome, ScanOutcome::None);
        assert!(result.complete);
        assert!(result.challenges.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_an_unchecked_anchor_is_active() -> Result<(), PageError> {
        let result = scan(&FakePage::recaptcha(false)).await?;
        assert_eq!(result.outcome, ScanOutcome::Detected);
        assert_eq!(result.challenges.len(), 1);
        let challenge = &result.challenges[0];
        assert_eq!(challenge.state, ChallengeState::Active);
        assert_eq!(challenge.sitekey.as_deref(), Some("key"));
        assert_eq!(challenge.action.as_deref(), Some("login"));
        assert_eq!(
            challenge.frame.as_ref().map(|f| f.frame_id.as_str()),
            Some("anchor")
        );
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_an_open_bframe_is_active() -> Result<(), PageError> {
        let mut page = FakePage::recaptcha(false);
        page.frames.push(frame(
            "tiles",
            "https://www.google.com/recaptcha/api2/bframe?k=key",
        ));
        let mut main = probe(json!([widget("recaptcha_v2", "widget_only")]));
        main["frames"] = json!([{"url": page.frames[1].url, "visible": true}]);
        page.main = Mutex::new(VecDeque::from([main]));
        let result = scan(&page).await?;
        assert_eq!(result.challenges.len(), 1);
        assert_eq!(result.challenges[0].state, ChallengeState::Active);
        assert_eq!(
            result.challenges[0]
                .challenge_frame
                .as_ref()
                .map(|f| f.frame_id.as_str()),
            Some("tiles")
        );
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_an_open_bframe_stays_active_with_a_hidden_badge() -> Result<(), PageError> {
        let mut page = FakePage::recaptcha(false);
        page.frames[0].url.push_str("&size=invisible");
        let tiles = frame(
            "tiles",
            "https://www.google.com/recaptcha/api2/bframe?k=key",
        );
        let mut badge = widget("recaptcha_v2", "widget_only");
        badge["invisible"] = json!(true);
        let mut main = probe(json!([badge]));
        main["frames"] = json!([
            {"url": page.frames[0].url, "visible": false},
            {"url": tiles.url, "visible": true}
        ]);
        page.main = Mutex::new(VecDeque::from([main]));
        page.frames.push(tiles.clone());
        let result = scan(&page).await?;
        assert_eq!(result.challenges.len(), 1);
        assert_eq!(result.challenges[0].state, ChallengeState::Active);
        assert_eq!(result.challenges[0].challenge_frame, Some(tiles));
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_a_hidden_test_key_bframe_is_not_open() -> Result<(), PageError> {
        let mut page = FakePage::recaptcha(false);
        let mut tiles = frame(
            "hidden",
            "https://www.google.com/recaptcha/api2/bframe?k=key",
        );
        tiles.rect = Some(Rect {
            x: 1.0,
            y: -9982.5,
            width: 0.0,
            height: 0.0,
        });
        page.frames.push(tiles);
        let result = scan(&page).await?;
        assert_eq!(result.challenges.len(), 1);
        assert!(result.challenges[0].challenge_frame.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_checked_recaptcha_anchor_is_active() -> Result<(), PageError> {
        let page = FakePage::recaptcha(true);
        assert_eq!(
            scan(&page).await?.challenges[0].state,
            ChallengeState::Active
        );
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_expired_anchors_are_active() -> Result<(), PageError> {
        let mut page = FakePage::recaptcha(true);
        page.frame_result =
            Ok(json!({"widgets":[], "frames":[], "checked":true, "expired":true, "complete":true}));
        assert_eq!(
            scan(&page).await?.challenges[0].state,
            ChallengeState::Active
        );
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_an_untriggered_invisible_widget_is_not_blocking() -> Result<(), PageError> {
        let mut page = FakePage::recaptcha(false);
        page.frames[0].url.push_str("&size=invisible");
        assert_eq!(
            scan(&page).await?.challenges[0].state,
            ChallengeState::WidgetOnly
        );
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_a_v3_badge_is_widget_only() -> Result<(), PageError> {
        let result = scan(&FakePage::new(json!([widget(
            "recaptcha_v3",
            "widget_only"
        )])))
        .await?;
        assert_eq!(result.challenges[0].kind, CaptchaKind::RecaptchaV3);
        assert_eq!(result.challenges[0].state, ChallengeState::WidgetOnly);
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_closed_shadow_turnstile_is_detected_from_frames() -> Result<(), PageError> {
        let mut page = FakePage::new(json!([]));
        page.frames.push(frame("cf", "https://challenges.cloudflare.com/cdn-cgi/challenge-platform/h/g/turnstile/if/ov2/av0/rcv/id/1x00000000000000000000AA/light/normal"));
        let result = scan(&page).await?;
        assert_eq!(result.challenges.len(), 1);
        assert_eq!(result.challenges[0].kind, CaptchaKind::Turnstile);
        assert_eq!(result.challenges[0].state, ChallengeState::Active);
        assert_eq!(
            result.challenges[0].sitekey.as_deref(),
            Some("1x00000000000000000000AA")
        );
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_a_closed_shadow_turnstile_with_frame_is_active() -> Result<(), PageError> {
        let mut page = FakePage::new(json!([widget("turnstile", "unknown")]));
        page.frames.push(frame(
            "cf",
            "https://challenges.cloudflare.com/turnstile?sitekey=key",
        ));
        let result = scan(&page).await?;
        assert_eq!(result.challenges.len(), 1);
        assert_eq!(result.challenges[0].state, ChallengeState::Active);
        assert_eq!(
            result.challenges[0]
                .frame
                .as_ref()
                .map(|f| f.frame_id.as_str()),
            Some("cf")
        );
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_cloudflare_full_page_challenges_are_recognized() -> Result<(), PageError> {
        let result = scan(&FakePage::new(json!([widget(
            "cloudflare_challenge",
            "active"
        )])))
        .await?;
        assert_eq!(result.challenges[0].kind, CaptchaKind::CloudflareChallenge);
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_hcaptcha_frames_are_recognized() -> Result<(), PageError> {
        let mut page = FakePage::new(json!([]));
        page.frames.push(frame(
            "h",
            "https://newassets.hcaptcha.com/captcha/v1/abc/static/hcaptcha.html#sitekey=key",
        ));
        assert_eq!(scan(&page).await?.challenges[0].kind, CaptchaKind::Hcaptcha);
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_fragment_stripped_frames_keep_widget_identity() -> Result<(), PageError> {
        let base = "https://newassets.hcaptcha.com/captcha/v1/abc/static/hcaptcha.html";
        let visible_url = format!("{base}#frame=checkbox&id=one&sitekey=key");
        let hidden_url = format!("{base}#frame=challenge&id=one&sitekey=key");
        let mut info = widget("hcaptcha", "active");
        info["sitekey"] = json!("key");
        info["frameUrl"] = json!(visible_url);
        let mut main = probe(json!([info]));
        main["frames"] = json!([
            {"url":visible_url,"visible":true},
            {"url":hidden_url,"visible":false}
        ]);
        let mut page = FakePage::new(json!([]));
        page.main = Mutex::new(VecDeque::from([main]));
        page.frames.push(frame("checkbox", base));
        let mut frame_probe = probe(json!([]));
        frame_probe["url"] = json!(visible_url);
        page.frame_result = Ok(frame_probe);
        let result = scan(&page).await?;
        assert!(result.complete);
        assert_eq!(result.challenges.len(), 1);
        assert_eq!(result.challenges[0].state, ChallengeState::Active);
        assert_eq!(
            result.challenges[0]
                .frame
                .as_ref()
                .map(|f| f.frame_id.as_str()),
            Some("checkbox")
        );
        let mut hidden_probe = probe(json!([]));
        hidden_probe["url"] = json!(hidden_url);
        page.frame_result = Ok(hidden_probe);
        page.frames[0].frame_id = "hidden".into();
        let result = scan(&page).await?;
        assert_eq!(result.challenges.len(), 1);
        assert!(result.challenges[0].frame.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_other_unsupported_provider_frames_are_recognized() -> Result<(), PageError>
    {
        for (url, kind) in [
            (
                "https://client-api.arkoselabs.com/fc/widget",
                CaptchaKind::Arkose,
            ),
            ("https://captcha.awswaf.com/widget", CaptchaKind::AwsWaf),
            ("https://gcaptcha4.geetest.com/load", CaptchaKind::Geetest),
        ] {
            let mut page = FakePage::new(json!([]));
            page.frames.push(frame("unsupported", url));
            assert_eq!(scan(&page).await?.challenges[0].kind, kind);
        }
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_frame_errors_keep_partial_findings() -> Result<(), PageError> {
        let mut page = FakePage::recaptcha(false);
        page.frame_result = Err(PageError::Browser("frame vanished".into()));
        let result = scan(&page).await?;
        assert!(!result.complete);
        assert_eq!(result.outcome, ScanOutcome::Detected);
        assert_eq!(result.challenges[0].state, ChallengeState::Unknown);
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_an_unreadable_unrelated_frame_prevents_none() -> Result<(), PageError> {
        let mut page = FakePage::new(json!([]));
        page.frames
            .push(frame("other", "https://fixture.test/child"));
        page.frame_result = Err(PageError::Browser("unreadable".into()));
        let result = scan(&page).await?;
        assert!(!result.complete);
        assert_eq!(result.outcome, ScanOutcome::Unknown);
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_the_total_scan_budget_is_bounded() -> Result<(), PageError> {
        let mut page = FakePage::new(json!([]));
        page.frame_delay = Duration::from_secs(10);
        let started = tokio::time::Instant::now();
        let result = detect(&page, Duration::from_secs(2)).await?;
        assert!(!result.complete);
        assert_eq!(result.outcome, ScanOutcome::Unknown);
        assert!(started.elapsed() <= Duration::from_secs(2));
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_navigation_discards_findings_and_rescans() -> Result<(), PageError> {
        let page = FakePage::new(json!([]));
        *page
            .main
            .lock()
            .map_err(|e| PageError::Browser(e.to_string()))? = VecDeque::from([
            probe(json!([widget("hcaptcha", "active")])),
            probe(json!([])),
        ]);
        *page
            .documents
            .lock()
            .map_err(|e| PageError::Browser(e.to_string()))? =
            VecDeque::from([document("a"), document("b"), document("b")]);
        let result = scan(&page).await?;
        assert_eq!(result.outcome, ScanOutcome::None);
        assert!(result.complete);
        assert_eq!(result.document, document("b"));
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_repeated_navigation_is_incomplete() -> Result<(), PageError> {
        let page = FakePage::new(json!([widget("hcaptcha", "active")]));
        *page
            .documents
            .lock()
            .map_err(|e| PageError::Browser(e.to_string()))? =
            VecDeque::from([document("a"), document("b"), document("c")]);
        let result = scan(&page).await?;
        assert!(!result.complete);
        assert_eq!(result.outcome, ScanOutcome::Unknown);
        assert!(result.challenges.is_empty());
        assert_eq!(result.document, document("c"));
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_bad_probe_json_never_reports_none() -> Result<(), PageError> {
        let page = FakePage::new(json!([]));
        *page
            .main
            .lock()
            .map_err(|e| PageError::Browser(e.to_string()))? = VecDeque::from([Value::Null]);
        let result = scan(&page).await?;
        assert!(!result.complete);
        assert_eq!(result.outcome, ScanOutcome::Unknown);
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_a_v3_anchor_is_not_a_second_v2_widget() -> Result<(), PageError> {
        let mut page = FakePage::recaptcha(false);
        let mut badge = widget("recaptcha_v3", "widget_only");
        badge["sitekey"] = json!("key");
        page.main = Mutex::new(VecDeque::from([probe(json!([badge]))]));
        page.frames[0].url.push_str("&size=invisible");
        let result = scan(&page).await?;
        assert_eq!(result.challenges.len(), 1);
        assert_eq!(result.challenges[0].kind, CaptchaKind::RecaptchaV3);
        assert_eq!(result.challenges[0].state, ChallengeState::WidgetOnly);
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_separate_widgets_with_the_same_key_remain_separate() -> Result<(), PageError>
    {
        let mut page = FakePage::recaptcha(false);
        page.frames.push(frame(
            "second",
            "https://www.google.com/recaptcha/api2/anchor?k=key&cb=second",
        ));
        page.frame_results.insert(
            "anchor".into(),
            json!({"widgets":[], "frames":[], "checked":true, "expired":false, "complete":true}),
        );
        let mut first = widget("recaptcha_v2", "unknown");
        first["sitekey"] = json!("key");
        first["frameUrl"] = json!(page.frames[0].url);
        let mut second = widget("recaptcha_v2", "unknown");
        second["sitekey"] = json!("key");
        second["frameUrl"] = json!(page.frames[1].url);
        page.main = Mutex::new(VecDeque::from([probe(json!([first, second]))]));
        let result = scan(&page).await?;
        assert_eq!(result.challenges.len(), 2);
        assert_eq!(result.challenges[0].state, ChallengeState::Active);
        assert_eq!(result.challenges[1].state, ChallengeState::Active);
        assert_eq!(
            result.challenges[0]
                .frame
                .as_ref()
                .map(|f| f.frame_id.as_str()),
            Some("second")
        );
        assert_eq!(
            result.challenges[1]
                .frame
                .as_ref()
                .map(|f| f.frame_id.as_str()),
            Some("anchor")
        );
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_full_page_cloudflare_is_not_an_ordinary_turnstile() -> Result<(), PageError>
    {
        let mut page = FakePage::new(json!([
            widget("cloudflare_challenge", "active"),
            widget("turnstile", "active")
        ]));
        page.frames.push(frame(
            "cf",
            "https://challenges.cloudflare.com/turnstile?sitekey=key",
        ));
        let result = scan(&page).await?;
        assert_eq!(result.challenges.len(), 1);
        assert_eq!(result.challenges[0].kind, CaptchaKind::CloudflareChallenge);
        Ok(())
    }

    /// What the main scan reports for a page carrying only Cloudflare bot management's
    /// `_cf_chl_opt`, which ordinary pages such as dash.cloudflare.com/login and luma.com set.
    fn cloudflare_marker() -> Value {
        let mut marker = widget("cloudflare_challenge", "active");
        marker["marker"] = json!(true);
        marker
    }

    #[tokio::test]
    async fn tests_that_a_turnstile_beside_cloudflares_marker_is_the_challenge()
    -> Result<(), PageError> {
        let mut page = FakePage::new(json!([cloudflare_marker(), widget("turnstile", "active")]));
        page.frames.push(frame(
            "cf",
            "https://challenges.cloudflare.com/turnstile?sitekey=key",
        ));
        let result = scan(&page).await?;
        assert_eq!(result.challenges.len(), 1, "{:?}", result.challenges);
        assert_eq!(result.challenges[0].kind, CaptchaKind::Turnstile);
        assert_eq!(
            result.challenges[0]
                .frame
                .as_ref()
                .map(|f| f.frame_id.as_str()),
            Some("cf")
        );
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_a_turnstile_frame_beside_cloudflares_marker_is_the_challenge()
    -> Result<(), PageError> {
        // dash.cloudflare.com/login: no .cf-turnstile element, only the widget's frame.
        let mut page = FakePage::new(json!([cloudflare_marker()]));
        page.frames.push(frame(
            "cf",
            "https://challenges.cloudflare.com/turnstile?sitekey=key",
        ));
        let result = scan(&page).await?;
        assert_eq!(result.challenges.len(), 1, "{:?}", result.challenges);
        assert_eq!(result.challenges[0].kind, CaptchaKind::Turnstile);
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_a_loaded_captcha_script_does_not_outrank_cloudflares_marker()
    -> Result<(), PageError> {
        // dash.cloudflare.com/login loads the Turnstile SDK for an invisible widget, and a page
        // may load reCAPTCHA v3: neither shows anything, so the marker's challenge stands.
        for script in ["turnstile", "recaptcha_v3"] {
            let result = scan(&FakePage::new(json!([
                cloudflare_marker(),
                widget(script, "widget_only")
            ])))
            .await?;
            assert!(
                result
                    .challenges
                    .iter()
                    .any(|c| c.kind == CaptchaKind::CloudflareChallenge),
                "{script}: {:?}",
                result.challenges
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_cloudflares_marker_alone_still_reports_a_challenge() -> Result<(), PageError>
    {
        let result = scan(&FakePage::new(json!([cloudflare_marker()]))).await?;
        assert_eq!(result.challenges.len(), 1);
        assert_eq!(result.challenges[0].kind, CaptchaKind::CloudflareChallenge);
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_lookalike_hosts_are_not_provider_frames() -> Result<(), PageError> {
        let mut page = FakePage::new(json!([]));
        page.frames.push(frame(
            "spoof",
            "https://evilgoogle.com/recaptcha/api2/anchor?k=key",
        ));
        assert_eq!(scan(&page).await?.outcome, ScanOutcome::None);
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_enterprise_frame_metadata_is_retained() -> Result<(), PageError> {
        let mut page = FakePage::recaptcha(false);
        page.frames[0].url =
            "https://www.recaptcha.net/recaptcha/enterprise/anchor?k=key&s=proof&sa=login".into();
        let mut info = widget("recaptcha_v2", "unknown");
        info["callback"] = json!("<inline>");
        page.main = Mutex::new(VecDeque::from([probe(json!([info]))]));
        let result = scan(&page).await?;
        let challenge = &result.challenges[0];
        assert!(challenge.enterprise);
        assert_eq!(challenge.sitekey.as_deref(), Some("key"));
        assert_eq!(challenge.recaptcha_s.as_deref(), Some("proof"));
        assert_eq!(challenge.callback.as_deref(), Some("<inline>"));
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_an_exhausted_budget_never_reports_none() -> Result<(), PageError> {
        let result = detect(&FakePage::new(json!([])), Duration::ZERO).await?;
        assert!(!result.complete);
        assert_eq!(result.outcome, ScanOutcome::Unknown);
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_a_visible_bframe_alone_is_a_detected_challenge() -> Result<(), PageError> {
        let mut page = FakePage::new(json!([]));
        page.frames.push(frame(
            "tiles",
            "https://www.google.com/recaptcha/api2/bframe?k=key",
        ));
        let mut main = probe(json!([]));
        main["frames"] = json!([{"url":page.frames[0].url,"visible":true}]);
        page.main = Mutex::new(VecDeque::from([main]));
        let result = scan(&page).await?;
        assert_eq!(result.outcome, ScanOutcome::Detected);
        assert_eq!(result.challenges.len(), 1);
        assert_eq!(result.challenges[0].state, ChallengeState::Active);
        assert!(result.challenges[0].challenge_frame.is_some());
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_an_unreadable_normal_config_widget_is_not_widget_only()
    -> Result<(), PageError> {
        let mut page = FakePage::recaptcha(false);
        page.main = Mutex::new(VecDeque::from([probe(json!([widget(
            "recaptcha_v2",
            "widget_only"
        )]))]));
        page.frame_result = Err(PageError::Browser("anchor unavailable".into()));
        let result = scan(&page).await?;
        assert!(!result.complete);
        assert_eq!(result.challenges[0].state, ChallengeState::Unknown);
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires CAPTCHA_LIVE_CDP_PORT, CAPTCHA_LIVE_FIXTURE_PORT and an isolated dev browser"]
    async fn tests_that_live_detection_tracks_test_widgets()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::sync::Arc;

        use browseros_cdp::{CdpClient, ConnectOptions};
        use browseros_core::{Browser, pages::NewPageOptions};

        use super::super::page::LivePage;

        let cdp_port: u16 = std::env::var("CAPTCHA_LIVE_CDP_PORT")?.parse()?;
        let fixture_port: u16 = std::env::var("CAPTCHA_LIVE_FIXTURE_PORT")?.parse()?;
        let output = std::path::PathBuf::from(std::env::var("CAPTCHA_LIVE_OUTPUT_DIR")?);
        std::fs::create_dir_all(&output)?;
        let mut results = Vec::new();
        assert!((9000..=9999).contains(&cdp_port));
        assert!(![9010, 9011, 9121, 9211, 9212, 9213, 9214, 9215].contains(&cdp_port));
        let connection = Arc::new(CdpClient::connect(ConnectOptions::new(cdp_port)).await?);
        let browser = Browser::new(connection.clone());
        for (route, expected) in [
            ("no-captcha.html", None),
            (
                "recaptcha-v2.html",
                Some((CaptchaKind::RecaptchaV2, ChallengeState::Active)),
            ),
            (
                "turnstile-interactive.html",
                Some((CaptchaKind::Turnstile, ChallengeState::Active)),
            ),
            (
                "turnstile-pass.html",
                Some((CaptchaKind::Turnstile, ChallengeState::Active)),
            ),
            (
                "turnstile-cf-marker.html",
                Some((CaptchaKind::Turnstile, ChallengeState::Active)),
            ),
            (
                "cloudflare-wall.html",
                Some((CaptchaKind::CloudflareChallenge, ChallengeState::Active)),
            ),
            (
                "hcaptcha.html",
                Some((CaptchaKind::Hcaptcha, ChallengeState::Active)),
            ),
        ] {
            let url = format!("http://127.0.0.1:{fixture_port}/{route}");
            let id = browser.new_page(&url, NewPageOptions::default()).await?;
            let page = LivePage::with_dom_world(browser.view().await, id.clone(), live_dom_world());
            let ready = format!(
                "location.href === {} && document.readyState === 'complete' && {}",
                serde_json::to_string(&url)?,
                if expected.is_some() {
                    "window.__captchaFixture?.rendered === true"
                } else {
                    "true"
                }
            );
            tokio::time::timeout(Duration::from_secs(45), async {
                while page.eval_main(&ready).await.ok() != Some(json!(true)) {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            })
            .await?;
            let deadline = Instant::now() + Duration::from_secs(30);
            let before = loop {
                let result = detect(&page, Duration::from_secs(2)).await?;
                let matches = match expected {
                    None => result.outcome == ScanOutcome::None && result.challenges.is_empty(),
                    Some((kind, state)) => {
                        // A challenge page is the whole document, not a frame.
                        result.challenges.len() == 1
                            && result.challenges[0].kind == kind
                            && result.challenges[0].state == state
                            && (result.challenges[0].frame.is_some()
                                || kind == CaptchaKind::CloudflareChallenge)
                    }
                };
                if result.complete && matches {
                    break result;
                }
                assert!(Instant::now() < deadline, "{route}: {result:?}");
                tokio::time::sleep(Duration::from_millis(100)).await;
            };
            results.push(json!({"fixture":route,"before":before}));
            if route == "recaptcha-v2.html" {
                assert!(before.challenges[0].challenge_frame.is_none());
                let frame = before.challenges[0].frame.as_ref().ok_or("no anchor")?;
                let rect = page
                    .query_rect_in_frame(frame, "#recaptcha-anchor")
                    .await?
                    .ok_or("no checkbox")?;
                let (x, y) = rect.center();
                page.click_at(x, y).await?;
                let deadline = Instant::now() + Duration::from_secs(20);
                loop {
                    let checked = page
                        .eval_in_frame(
                            frame,
                            "document.querySelector('#recaptcha-anchor')?.getAttribute('aria-checked') === 'true'",
                        )
                        .await
                        .ok()
                        == Some(json!(true));
                    let after = detect(&page, Duration::from_secs(2)).await?;
                    if checked
                        && after.complete
                        && after.challenges.len() == 1
                        && after.challenges[0].state == ChallengeState::Active
                    {
                        assert_eq!(before.document, after.document);
                        results.push(json!({"fixture":route,"after":after}));
                        break;
                    }
                    assert!(Instant::now() < deadline, "{route}: {after:?}");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
            browser.close_page(id).await?;
            std::fs::write(
                output.join("live-adapter-results.json"),
                serde_json::to_vec_pretty(&results)?,
            )?;
        }
        connection.disconnect().await;
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires an owned dev browser and CAPTCHA_LIVE_CASES_FILE"]
    async fn tests_that_live_detection_matches_cases_within_budget() -> anyhow::Result<()> {
        use super::super::page::LivePage;
        use browseros_cdp::{CdpClient, ConnectOptions};
        use browseros_core::{Browser, pages::NewPageOptions};
        use std::sync::Arc;

        let port: u16 = std::env::var("CAPTCHA_LIVE_CDP_PORT")?.parse()?;
        assert!(![9010, 9011, 9121, 9211, 9212, 9213, 9214, 9215].contains(&port));
        let cases: Vec<Value> =
            serde_json::from_slice(&std::fs::read(std::env::var("CAPTCHA_LIVE_CASES_FILE")?)?)?;
        let connection = Arc::new(CdpClient::connect(ConnectOptions::new(port)).await?);
        let browser = Browser::new(connection.clone());
        let mut results = Vec::new();
        for case in cases {
            let url = case["url"]
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("missing URL"))?;
            let id = browser.new_page(url, NewPageOptions::default()).await?;
            let page = LivePage::new(browser.view().await, id.clone());
            let ready = case["ready"]
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("missing readiness probe"))?;
            let deadline = Instant::now() + Duration::from_secs(30);
            while page.eval_main(ready).await.ok() != Some(json!(true)) {
                anyhow::ensure!(Instant::now() < deadline, "{} never ready", case["id"]);
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            for _ in 0..case["samples"].as_u64().unwrap_or(1) {
                let start = Instant::now();
                let result = detect(&page, Duration::from_secs(2)).await?;
                let elapsed_ms = start.elapsed().as_millis();
                results.push(json!({"id":case["id"],"scanMs":elapsed_ms,"detection":result}));
                std::fs::write(
                    std::env::var("CAPTCHA_LIVE_RESULTS_FILE")?,
                    serde_json::to_vec_pretty(&results)?,
                )?;
                anyhow::ensure!(
                    result.complete && elapsed_ms < 2000,
                    "{} incomplete or over budget",
                    case["id"]
                );
                if let Some(kind) = case["kind"].as_str() {
                    let challenge = result
                        .challenges
                        .iter()
                        .find(|c| c.kind.as_str() == kind)
                        .ok_or_else(|| anyhow::anyhow!("{} missing {kind}", case["id"]))?;
                    assert_eq!(
                        serde_json::to_value(challenge.state)?,
                        case["state"],
                        "{}",
                        case["id"]
                    );
                    assert_eq!(
                        challenge.host_frame.is_some(),
                        case["child"] == true,
                        "{}",
                        case["id"]
                    );
                }
            }
            browser.close_page(id).await?;
        }
        connection.disconnect().await;
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires an owned dev browser at CAPTCHA_LIVE_CDP_PORT"]
    async fn tests_that_live_arkose_session_tokens_remain_active() -> anyhow::Result<()> {
        use super::super::page::LivePage;
        use browseros_cdp::{CdpClient, ConnectOptions};
        use browseros_core::{Browser, pages::NewPageOptions};
        let port: u16 = std::env::var("CAPTCHA_LIVE_CDP_PORT")?.parse()?;
        assert!(![9010, 9011, 9121, 9211, 9212, 9213, 9214, 9215].contains(&port));
        let connection = std::sync::Arc::new(CdpClient::connect(ConnectOptions::new(port)).await?);
        let browser = Browser::new(connection.clone());
        let id = browser
            .new_page("about:blank", NewPageOptions::default())
            .await?;
        let page = LivePage::new(browser.view().await, id.clone());
        page.eval_main(r#"document.body.innerHTML = '<div data-pkey="test-key" style="width:300px;height:100px">FunCaptcha<input id="FunCaptcha-Token" name="fc-token" value="session-token|pk=test-key|surl=https://funcaptcha.com"></div>'; null"#).await?;
        let result = detect(&page, Duration::from_secs(2)).await?;
        assert!(result.complete);
        assert_eq!(result.challenges.len(), 1);
        assert_eq!(result.challenges[0].kind, CaptchaKind::Arkose);
        assert_eq!(result.challenges[0].state, ChallengeState::Active);
        browser.close_page(id).await?;
        connection.disconnect().await;
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_scan_snippets_do_not_assign_page_globals_or_ids() -> Result<(), PageError> {
        let page = FakePage::recaptcha(false);
        scan(&page).await?;
        for script in page
            .scripts
            .lock()
            .map_err(|e| PageError::Browser(e.to_string()))?
            .iter()
        {
            assert!(!script.contains(".id ="));
            assert!(!script.contains(".id="));
            for part in script.split("window.").skip(1) {
                let name = part
                    .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                    .next()
                    .unwrap_or("");
                let tail = part[name.len()..].trim_start();
                assert!(!tail.starts_with('=') || tail.starts_with("=="));
            }
        }
        Ok(())
    }

    /// `CAPTCHA_LIVE_DOM_WORLD=page` runs the live tests under the host's opt-out.
    fn live_dom_world() -> crate::page::DomWorld {
        if std::env::var("CAPTCHA_LIVE_DOM_WORLD").as_deref() == Ok("page") {
            crate::page::DomWorld::Page
        } else {
            crate::page::DomWorld::Isolated
        }
    }

    const RECAPTCHA_TEST_KEY: &str = "6LeIxAcTAAAAAJcZVRqyHh71UMIEGNQ_MXjiZKhI";
    const TURNSTILE_PASS_KEY: &str = "1x00000000000000000000AA";

    /// Serves `pages` on an ephemeral loopback port and returns their base URL on `localhost`.
    async fn serve_live_pages(
        pages: Vec<(&'static str, String)>,
    ) -> anyhow::Result<(String, tokio::task::JoinHandle<()>)> {
        use axum::{Router, response::Html, routing::get};

        let mut app = Router::new();
        for (path, html) in pages {
            app = app.route(path, get(move || async move { Html(html) }));
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://localhost:{}", listener.local_addr()?.port());
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok((base, task))
    }

    async fn live_vendor_detection(
        url: &str,
        ready: &str,
        settled: impl Fn(&Detection) -> bool,
    ) -> anyhow::Result<(Detection, Value)> {
        use super::super::page::LivePage;
        use browseros_cdp::{CdpClient, ConnectOptions};
        use browseros_core::{Browser, pages::NewPageOptions};

        let port: u16 = std::env::var("CAPTCHA_LIVE_CDP_PORT")?.parse()?;
        assert!((9000..=9999).contains(&port));
        assert!(![9010, 9011, 9121, 9200, 9211, 9212, 9213, 9214, 9215, 9916].contains(&port));
        let connection = std::sync::Arc::new(CdpClient::connect(ConnectOptions::new(port)).await?);
        let browser = Browser::new(connection.clone());
        let id = browser.new_page(url, NewPageOptions::default()).await?;
        let page = LivePage::with_dom_world(browser.view().await, id.clone(), live_dom_world());
        let outcome = async {
            tokio::time::timeout(Duration::from_secs(45), async {
                while page.eval_main(ready).await.ok() != Some(json!(true)) {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            })
            .await?;
            let deadline = Instant::now() + Duration::from_secs(30);
            loop {
                let result = detect(&page, Duration::from_secs(2)).await?;
                if settled(&result) || Instant::now() >= deadline {
                    let marks = page.eval_main("window.__marks || null").await?;
                    return anyhow::Ok((result, marks));
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        }
        .await;
        browser.close_page(id).await?;
        connection.disconnect().await;
        outcome
    }

    #[tokio::test]
    #[ignore = "requires an owned dev browser at CAPTCHA_LIVE_CDP_PORT and network access to Google"]
    #[expect(
        clippy::print_stderr,
        reason = "an ignored live test shows what the vendor scripts produced"
    )]
    async fn tests_that_live_recaptcha_widgets_with_one_key_stay_separate() -> anyhow::Result<()> {
        let html = format!(
            r#"<!doctype html><title>reCAPTCHA</title><body>
<form><div class="g-recaptcha" id="auto" data-sitekey="{RECAPTCHA_TEST_KEY}"></div>
<div id="plain"></div><div id="callback"></div><div id="removed"></div></form>
<script>
window.onRc = function() {{
  grecaptcha.render(document.getElementById('auto'));
  grecaptcha.render(document.getElementById('plain'), {{sitekey: '{RECAPTCHA_TEST_KEY}'}});
  grecaptcha.render(document.getElementById('callback'), {{sitekey: '{RECAPTCHA_TEST_KEY}', callback: function() {{}}}});
  grecaptcha.render(document.getElementById('removed'), {{sitekey: '{RECAPTCHA_TEST_KEY}'}});
  document.getElementById('removed').remove();
  window.__marks = {{callbackAnchor: document.querySelector('#callback iframe').src}};
}};
</script>
<script src="https://www.google.com/recaptcha/api.js?onload=onRc&render=explicit" async defer></script>
</body>"#
        );
        let (base, server) = serve_live_pages(vec![("/recaptcha", html)]).await?;
        let (result, marks) = live_vendor_detection(
            &format!("{base}/recaptcha"),
            "!!window.__marks && document.querySelectorAll('iframe[src*=\"/anchor\"]').length === 3",
            |r| r.complete && r.challenges.len() == 3 && r.challenges.iter().all(|c| c.frame.is_some()),
        )
        .await?;
        server.abort();
        eprintln!("live recaptcha: {}", serde_json::to_string(&result)?);
        assert!(result.complete, "{result:#?}");
        assert_eq!(result.challenges.len(), 3, "{result:#?}");
        let frames: std::collections::HashSet<_> = result
            .challenges
            .iter()
            .filter_map(|c| c.frame.as_ref().map(|f| f.frame_id.clone()))
            .collect();
        assert_eq!(frames.len(), 3, "{result:#?}");
        let callback_anchor = marks["callbackAnchor"].as_str().unwrap_or_default();
        for challenge in &result.challenges {
            assert_eq!(challenge.kind, CaptchaKind::RecaptchaV2);
            assert_eq!(challenge.sitekey.as_deref(), Some(RECAPTCHA_TEST_KEY));
            let with_callback = challenge
                .frame
                .as_ref()
                .is_some_and(|f| f.url == callback_anchor);
            assert_eq!(
                challenge.callback.as_deref(),
                with_callback.then_some("<inline>"),
                "{challenge:#?}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires an owned dev browser at CAPTCHA_LIVE_CDP_PORT and network access to Cloudflare"]
    #[expect(
        clippy::print_stderr,
        reason = "an ignored live test shows what the vendor scripts produced"
    )]
    async fn tests_that_live_turnstile_widgets_with_one_key_stay_separate() -> anyhow::Result<()> {
        let html = format!(
            r#"<!doctype html><title>Turnstile</title><body>
<form><div id="first"></div><div id="second"></div></form>
<script>
window.onTs = function() {{
  window.__marks = {{ids: [turnstile.render('#first', {{sitekey: '{TURNSTILE_PASS_KEY}'}}),
    turnstile.render('#second', {{sitekey: '{TURNSTILE_PASS_KEY}'}})]}};
}};
</script>
<script src="https://challenges.cloudflare.com/turnstile/v0/api.js?onload=onTs&render=explicit" async defer></script>
</body>"#
        );
        let (base, server) = serve_live_pages(vec![("/turnstile", html)]).await?;
        let (result, _) =
            live_vendor_detection(&format!("{base}/turnstile"), "!!window.__marks", |r| {
                r.complete
                    && r.challenges.len() == 2
                    && r.challenges.iter().all(|c| c.frame.is_some())
            })
            .await?;
        server.abort();
        eprintln!("live turnstile: {}", serde_json::to_string(&result)?);
        assert_eq!(result.challenges.len(), 2, "{result:#?}");
        let frames: std::collections::HashSet<_> = result
            .challenges
            .iter()
            .filter_map(|c| c.frame.as_ref().map(|f| f.frame_id.clone()))
            .collect();
        assert_eq!(frames.len(), 2, "{result:#?}");
        assert!(
            result
                .challenges
                .iter()
                .all(|c| c.kind == CaptchaKind::Turnstile)
        );
        Ok(())
    }

    async fn live_dom_detection(html: &str, setup: &str) -> anyhow::Result<Detection> {
        use super::super::page::LivePage;
        use browseros_cdp::{CdpClient, ConnectOptions};
        use browseros_core::{Browser, pages::NewPageOptions};

        let port: u16 = std::env::var("CAPTCHA_LIVE_CDP_PORT")?.parse()?;
        assert!(![9010, 9011, 9121, 9211, 9212, 9213, 9214, 9215].contains(&port));
        let connection = std::sync::Arc::new(CdpClient::connect(ConnectOptions::new(port)).await?);
        let browser = Browser::new(connection.clone());
        let id = browser
            .new_page("about:blank", NewPageOptions::default())
            .await?;
        let page = LivePage::with_dom_world(browser.view().await, id.clone(), live_dom_world());
        page.eval_main(&format!(
            "document.body.innerHTML = {}; {setup}; null",
            serde_json::to_string(html)?
        ))
        .await?;
        let result = detect(&page, Duration::from_secs(2)).await;
        browser.close_page(id).await?;
        connection.disconnect().await;
        Ok(result?)
    }

    #[tokio::test]
    #[ignore = "requires an owned dev browser at CAPTCHA_LIVE_CDP_PORT"]
    async fn tests_that_a_render_key_without_a_bound_client_stays_v3() -> anyhow::Result<()> {
        let result = live_dom_detection(
            r#"<script src="https://www.google.com/recaptcha/api.js?render=score-key"></script>"#,
            "",
        )
        .await?;
        assert!(result.complete);
        let [challenge] = result.challenges.as_slice() else {
            anyhow::bail!("expected one v3 widget, got {:?}", result.challenges);
        };
        assert_eq!(challenge.kind, CaptchaKind::RecaptchaV3);
        assert_eq!(challenge.state, ChallengeState::WidgetOnly);
        assert_eq!(challenge.sitekey.as_deref(), Some("score-key"));
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires an owned dev browser at CAPTCHA_LIVE_CDP_PORT"]
    async fn tests_that_live_page_settings_arrive_whole() -> anyhow::Result<()> {
        let long = "k".repeat(3000);
        let recaptcha = live_dom_detection(
            "<div style=\"width:304px;height:78px\"><textarea id=\"g-recaptcha-response\" name=\"g-recaptcha-response\" style=\"display:none\"></textarea></div>",
            &format!("window.___grecaptcha_cfg = {{clients: {{0: {{a: {{sitekey: 'key', s: '{long}'}}}}}}}}"),
        )
        .await?;
        assert!(recaptcha.complete);
        assert_eq!(recaptcha.challenges.len(), 1, "{:?}", recaptcha.challenges);
        assert_eq!(recaptcha.challenges[0].kind, CaptchaKind::RecaptchaV2);
        assert_eq!(recaptcha.challenges[0].sitekey.as_deref(), Some("key"));
        assert_eq!(
            recaptcha.challenges[0].recaptcha_s.as_deref(),
            Some(long.as_str())
        );

        // The top document's key comes through the vendor read, a child's through its gate.
        let aws = "<div id=\"captcha-container\" style=\"width:300px;height:100px\">AWS WAF</div>";
        let settings = format!("gokuProps = {{key: '{long}'}}");
        for (html, setup, in_child) in [
            (aws.to_owned(), format!("window.{settings}"), false),
            (
                "<iframe style=\"width:360px;height:180px\"></iframe>".to_owned(),
                format!(
                    "const f = document.querySelector('iframe'); f.contentDocument.body.innerHTML = {}; f.contentWindow.{settings}",
                    serde_json::to_string(aws)?
                ),
                true,
            ),
        ] {
            let result = live_dom_detection(&html, &setup).await?;
            assert!(result.complete, "in child: {in_child}");
            assert_eq!(result.challenges.len(), 1, "{:?}", result.challenges);
            let challenge = &result.challenges[0];
            assert_eq!(challenge.kind, CaptchaKind::AwsWaf);
            assert_eq!(challenge.host_frame.is_some(), in_child);
            assert_eq!(challenge.sitekey.as_deref(), Some(long.as_str()));
        }
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires an owned dev browser at CAPTCHA_LIVE_CDP_PORT"]
    async fn tests_that_live_filled_response_tokens_keep_widgets_active() -> anyhow::Result<()> {
        for (attribute, field, kind) in [
            (
                "class=\"geetest_widget\"",
                "captcha_output",
                CaptchaKind::Geetest,
            ),
            (
                "id=\"awswaf-widget\"",
                "captcha_voucher",
                CaptchaKind::AwsWaf,
            ),
        ] {
            for inside in [false, true] {
                let token = format!("<input name=\"{field}\" value=\"old-answer\">");
                let html = format!(
                    "<div {attribute} style=\"width:300px;height:100px\">Widget{}</div>{}",
                    if inside { &token } else { "" },
                    if inside { "" } else { &token }
                );
                let result = live_dom_detection(&html, "").await?;
                assert!(result.complete);
                assert_eq!(result.challenges.len(), 1);
                assert_eq!(result.challenges[0].kind, kind);
                assert_eq!(
                    result.challenges[0].state,
                    ChallengeState::Active,
                    "{kind:?}, inside={inside}"
                );
            }
        }
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires an owned dev browser at CAPTCHA_LIVE_CDP_PORT"]
    async fn tests_that_live_response_fields_in_shadows_do_not_duplicate_widgets()
    -> anyhow::Result<()> {
        for mode in ["open", "closed"] {
            let html = r#"<div class="g-recaptcha" data-sitekey="test" data-size="invisible" style="width:300px;height:100px"><x-response></x-response></div>"#;
            let setup = format!(
                "document.querySelector('x-response').attachShadow({{mode:'{mode}'}}).innerHTML = '<textarea name=\"g-recaptcha-response\"></textarea>'"
            );
            let result = live_dom_detection(html, &setup).await?;
            assert!(result.complete);
            assert_eq!(result.challenges.len(), 1, "{mode}");
            assert_eq!(result.challenges[0].kind, CaptchaKind::RecaptchaV2);
            assert_eq!(result.challenges[0].state, ChallengeState::WidgetOnly);
        }
        Ok(())
    }

    fn eval_dom_scan(
        dom_setup: &str,
        vendor: Option<&Vendor>,
        url: &str,
        is_top: bool,
    ) -> anyhow::Result<Value> {
        let script = dom_script(vendor);
        let url_json = serde_json::to_string(url)?;
        let harness = format!(
            r#"
const matchOne = (node, sel) => {{
    if (sel === '*') return true;
    const parts = sel.match(/\[[^\]]+\]|#[a-zA-Z0-9_-]+|\.[a-zA-Z0-9_-]+|[a-zA-Z0-9_-]+/g) || [];
    if (!parts.length) return false;
    for (const p of parts) {{
        if (p[0] === '#') {{ if (node.id !== p.slice(1)) return false; }}
        else if (p[0] === '.') {{ if (!node.classList.contains(p.slice(1))) return false; }}
        else if (p[0] === '[') {{
            const m = /^\[([a-zA-Z0-9_-]+)(?:(\*?=)"([^"]*)")?\]$/.exec(p);
            if (!m) return false;
            const v = node.getAttribute(m[1]);
            if (v === null) return false;
            if (m[2] === '=' && v !== m[3]) return false;
            if (m[2] === '*=' && !v.includes(m[3])) return false;
        }} else if (node.tag !== p.toLowerCase()) return false;
    }}
    return true;
}};
const walk = (nodes, out = []) => {{
    for (const n of nodes) {{ out.push(n); walk(n.children, out); }}
    return out;
}};
const roots = [];
const document = {{
    title: '',
    querySelectorAll: sel => walk(roots).filter(node => node.matches(sel)),
}};
const el = (tag, attrs = {{}}, children = [], opts = {{}}) => {{
    const dataset = {{}};
    for (const [k, v] of Object.entries(attrs)) {{
        if (k.startsWith('data-')) {{
            dataset[k.slice(5).replace(/-([a-z])/g, (_, c) => c.toUpperCase())] = v;
        }}
    }}
    const classes = (attrs.class || '').split(/\s+/).filter(Boolean);
    const node = {{
        tag: tag.toLowerCase(),
        attrs,
        children,
        parentElement: null,
        shadowRoot: null,
        isConnected: true,
        id: attrs.id || '',
        src: attrs.src || '',
        value: attrs.value || '',
        dataset,
        classList: {{ contains: c => classes.includes(c) }},
        getAttribute: name => Object.prototype.hasOwnProperty.call(attrs, name) ? attrs[name] : null,
        getRootNode: () => document,
        getBoundingClientRect: () => (opts.hidden || opts.zeroSize)
            ? {{ x: 0, y: 0, top: 0, left: 0, right: 0, bottom: 0, width: 0, height: 0 }}
            : {{ x: 10, y: 10, top: 10, left: 10, right: 310, bottom: 88, width: 300, height: 78 }},
        matches: sel => sel.split(',').some(part => matchOne(node, part.trim())),
        querySelectorAll: sel => walk(node.children).filter(child => child.matches(sel)),
        querySelector: sel => walk(node.children).find(child => child.matches(sel)) || null,
        _style: opts.hidden
            ? {{ display: 'none', visibility: 'hidden', opacity: '0' }}
            : {{ display: 'block', visibility: 'visible', opacity: '1' }},
    }};
    for (const child of children) child.parentElement = node;
    return node;
}};
globalThis.document = document;
globalThis.window = {{}};
globalThis.window.top = {is_top} ? globalThis.window : {{}};
const parsedUrl = new URL({url_json});
globalThis.location = {{ href: parsedUrl.href, origin: parsedUrl.origin, pathname: parsedUrl.pathname }};
Object.defineProperty(globalThis, 'performance', {{ value: {{ getEntriesByType: () => [] }} }});
globalThis.innerWidth = 1280;
globalThis.innerHeight = 800;
globalThis.getComputedStyle = node => node._style;
{dom_setup}
const scan = ({script});
console.log(JSON.stringify(scan([], false)));
"#
        );
        let output = std::process::Command::new("node")
            .args(["--input-type=module", "-e"])
            .arg(harness)
            .output()?;
        anyhow::ensure!(
            output.status.success(),
            "node DOM scan failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(serde_json::from_slice(&output.stdout)?)
    }

    #[tokio::test]
    async fn tests_that_visible_turnstile_with_filled_response_token_is_active()
    -> anyhow::Result<()> {
        let vendor = Vendor {
            complete: true,
            ..Vendor::default()
        };
        let cases = [
            (
                "declarative",
                r#"roots.push(el('div', {class: 'cf-turnstile', 'data-sitekey': '1x00000000000000000000AA'}, [
                    el('input', {name: 'cf-turnstile-response', value: 'stale-turnstile-token'})
                ]));"#,
            ),
            (
                "explicit",
                r#"roots.push(el('div', {}, [
                    el('input', {name: 'cf-turnstile-response', value: 'stale-turnstile-token'})
                ]));"#,
            ),
        ];
        for (label, dom) in cases {
            let main_probe = eval_dom_scan(dom, Some(&vendor), "https://fixture.test/", true)?;
            let mut page = FakePage::new(json!([]));
            page.main = Mutex::new(VecDeque::from([main_probe]));
            page.frames.push(frame(
                "cf",
                "https://challenges.cloudflare.com/cdn-cgi/challenge-platform/h/g/turnstile/if/ov2/av0/rcv/id/1x00000000000000000000AA/light/normal",
            ));
            let result = scan(&page).await?;
            assert!(result.complete, "{label}");
            assert_eq!(
                result.challenges.len(),
                1,
                "{label}: {:?}",
                result.challenges
            );
            assert_eq!(result.challenges[0].kind, CaptchaKind::Turnstile, "{label}");
            assert_eq!(
                result.challenges[0].state,
                ChallengeState::Active,
                "{label}"
            );
            assert_eq!(
                result.challenges[0]
                    .frame
                    .as_ref()
                    .map(|f| f.frame_id.as_str()),
                Some("cf"),
                "{label}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_checked_recaptcha_v2_with_filled_response_token_is_active()
    -> anyhow::Result<()> {
        let vendor = Vendor {
            complete: true,
            ..Vendor::default()
        };
        let anchor_url = "https://www.google.com/recaptcha/api2/anchor?k=key";
        let anchor_probe = eval_dom_scan(
            r#"roots.push(el('span', {id: 'recaptcha-anchor', 'aria-checked': 'true'}));"#,
            None,
            anchor_url,
            false,
        )?;
        assert_eq!(anchor_probe["checked"], json!(true));
        assert_eq!(anchor_probe["expired"], json!(false));

        for (label, dom) in [
            (
                "declarative",
                r#"roots.push(el('div', {class: 'g-recaptcha', 'data-sitekey': 'key'}, [
                    el('textarea', {name: 'g-recaptcha-response', value: 'stale-recaptcha-token'})
                ]));"#,
            ),
            (
                "explicit",
                r#"roots.push(el('div', {}, [
                    el('textarea', {name: 'g-recaptcha-response', value: 'stale-recaptcha-token'})
                ]));"#,
            ),
        ] {
            let main_probe = eval_dom_scan(dom, Some(&vendor), "https://fixture.test/", true)?;
            let mut page = FakePage::new(json!([]));
            page.main = Mutex::new(VecDeque::from([main_probe]));
            page.frames.push(frame("anchor", anchor_url));
            page.frame_result = Ok(anchor_probe.clone());
            let result = scan(&page).await?;
            assert!(result.complete, "{label}");
            assert_eq!(
                result.challenges.len(),
                1,
                "{label}: {:?}",
                result.challenges
            );
            assert_eq!(
                result.challenges[0].kind,
                CaptchaKind::RecaptchaV2,
                "{label}"
            );
            assert_eq!(
                result.challenges[0].state,
                ChallengeState::Active,
                "{label}"
            );
            assert_eq!(
                result.challenges[0]
                    .frame
                    .as_ref()
                    .map(|f| f.frame_id.as_str()),
                Some("anchor"),
                "{label}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_visible_geetest_and_aws_waf_with_filled_response_fields_are_active()
    -> anyhow::Result<()> {
        let vendor = Vendor {
            complete: true,
            ..Vendor::default()
        };
        let cases = [
            (
                CaptchaKind::Geetest,
                "https://gcaptcha4.geetest.com/load",
                r#"roots.push(el('div', {class: 'geetest_widget'}, [
                    el('input', {name: 'geetest_validate', value: 'old-validate'}),
                    el('input', {name: 'captcha_output', value: 'old-output'})
                ]));"#,
            ),
            (
                CaptchaKind::AwsWaf,
                "https://captcha.awswaf.com/widget",
                r#"roots.push(el('div', {id: 'awswaf-widget'}, [
                    el('input', {name: 'aws-waf-token', value: 'old-waf-token'}),
                    el('input', {name: 'captcha_voucher', value: 'old-voucher'})
                ]));"#,
            ),
        ];
        for (kind, frame_url, dom) in cases {
            for with_frame in [false, true] {
                let main_probe = eval_dom_scan(dom, Some(&vendor), "https://fixture.test/", true)?;
                let mut page = FakePage::new(json!([]));
                page.main = Mutex::new(VecDeque::from([main_probe]));
                if with_frame {
                    page.frames.push(frame("vendor", frame_url));
                }
                let result = scan(&page).await?;
                assert!(result.complete, "{kind:?}, with_frame={with_frame}");
                assert_eq!(
                    result.challenges.len(),
                    1,
                    "{kind:?}, with_frame={with_frame}: {:?}",
                    result.challenges
                );
                assert_eq!(result.challenges[0].kind, kind);
                assert_eq!(
                    result.challenges[0].state,
                    ChallengeState::Active,
                    "{kind:?}, with_frame={with_frame}"
                );
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_passive_script_and_v3_badge_stay_widget_only_while_real_widget_is_selected()
    -> anyhow::Result<()> {
        use std::sync::atomic::{AtomicU32, Ordering};

        use browseros_core::PageId;
        use tokio_util::sync::CancellationToken;

        use crate::{
            CaptchaSolver, SolveCtx, SolveDriver,
            config::CaptchaConfig,
            events::CaptchaEventBus,
            providers::{CaptchaBackend, ProviderChain},
            types::{Attempts, FlowResult, SolveMethod, SolveReason, SolveStatus},
        };

        struct SolverPage<'a>(&'a FakePage);
        impl CaptchaPage for SolverPage<'_> {
            async fn eval_main(&self, expression: &str) -> Result<Value, PageError> {
                if expression == "navigator.userAgent" {
                    return Ok(json!("fake-agent"));
                }
                self.0.eval_main(expression).await
            }
            async fn scan_dom(
                &self,
                frame: Option<&FrameRef>,
                function: &str,
            ) -> Result<Value, PageError> {
                self.0.scan_dom(frame, function).await
            }
            async fn frames(&self) -> Result<Vec<FrameRef>, PageError> {
                self.0.frames().await
            }
            async fn scan_frames(&self, budget: Option<Duration>) -> Result<FrameList, PageError> {
                self.0.scan_frames(budget).await
            }
            async fn frame_parent_ids(
                &self,
            ) -> Result<std::collections::HashMap<String, String>, PageError> {
                self.0.frame_parent_ids().await
            }
            async fn eval_in_frame(
                &self,
                frame: &FrameRef,
                expression: &str,
            ) -> Result<Value, PageError> {
                self.0.eval_in_frame(frame, expression).await
            }
            async fn eval_in_frame_main(
                &self,
                frame: &FrameRef,
                expression: &str,
            ) -> Result<Value, PageError> {
                self.0.eval_in_frame_main(frame, expression).await
            }
            async fn document(&self) -> Result<DocumentId, PageError> {
                self.0.document().await
            }
            async fn click_at(&self, x: f64, y: f64) -> Result<(), PageError> {
                self.0.click_at(x, y).await
            }
            async fn screenshot_clip(&self, rect: Rect) -> Result<String, PageError> {
                self.0.screenshot_clip(rect).await
            }
            async fn query_rect_in_frame(
                &self,
                frame: &FrameRef,
                selector: &str,
            ) -> Result<Option<Rect>, PageError> {
                self.0.query_rect_in_frame(frame, selector).await
            }
        }

        struct RecordingDriver {
            selected: Mutex<Vec<CaptchaKind>>,
            solve_calls: AtomicU32,
        }
        impl SolveDriver for RecordingDriver {
            async fn detect<P: CaptchaPage>(&self, page: &P) -> Result<Detection, PageError> {
                detect(page, Duration::from_secs(2)).await
            }
            async fn solve<P: CaptchaPage, B: CaptchaBackend>(
                &self,
                _: &SolveCtx<'_, P, B>,
                challenge: &Challenge,
            ) -> FlowResult {
                self.solve_calls.fetch_add(1, Ordering::Relaxed);
                if let Ok(mut selected) = self.selected.lock() {
                    selected.push(challenge.kind);
                }
                FlowResult {
                    status: SolveStatus::TokenApplied,
                    method: SolveMethod::Token,
                    reason: SolveReason::AwaitingSubmit,
                    attempts: Attempts {
                        token: 1,
                        ..Default::default()
                    },
                    paid_tasks: 1,
                    provider: None,
                    cost_usd: 0.0,
                    callback_ran: true,
                    message: "fresh token applied".into(),
                }
            }
        }

        let vendor = Vendor {
            complete: true,
            ..Vendor::default()
        };
        let passive_dom = r#"
roots.push(el('script', {src: 'https://js.hcaptcha.com/1/api.js'}));
roots.push(el('script', {src: 'https://www.google.com/recaptcha/api.js?render=v3-key'}));
roots.push(el('div', {class: 'grecaptcha-badge'}));
"#;
        let passive_probe =
            eval_dom_scan(passive_dom, Some(&vendor), "https://fixture.test/", true)?;
        let passive_page = FakePage::new(json!([]));
        *passive_page
            .main
            .lock()
            .map_err(|e| anyhow::anyhow!("{e}"))? = VecDeque::from([passive_probe]);
        let passive_detection = scan(&passive_page).await?;
        assert!(passive_detection.complete);
        assert_eq!(passive_detection.challenges.len(), 2);
        for kind in [CaptchaKind::Hcaptcha, CaptchaKind::RecaptchaV3] {
            let challenge = passive_detection
                .challenges
                .iter()
                .find(|c| c.kind == kind)
                .ok_or_else(|| anyhow::anyhow!("missing passive {kind:?}"))?;
            assert_eq!(challenge.state, ChallengeState::WidgetOnly, "{kind:?}");
        }

        let service = CaptchaSolver {
            providers: ProviderChain::new(&CaptchaConfig::default()),
            reservations: Default::default(),
            events: CaptchaEventBus::new(),
            forced_method: None,
        };
        let passive_driver = RecordingDriver {
            selected: Mutex::new(vec![]),
            solve_calls: AtomicU32::new(0),
        };
        let passive_outcome = service
            .solve_with(
                &SolverPage(&passive_page),
                PageId(1),
                CancellationToken::new(),
                false,
                Instant::now() + Duration::from_secs(2),
                &passive_driver,
            )
            .await
            .map_err(|e| anyhow::anyhow!("{e:?}"))?;
        assert_eq!(
            (passive_outcome.status, passive_outcome.reason),
            (SolveStatus::AlreadyClear, SolveReason::NotBlocking)
        );
        assert_eq!(passive_driver.solve_calls.load(Ordering::Relaxed), 0);

        let mixed_dom = format!(
            "{passive_dom}\nroots.push(el('div', {{class: 'cf-turnstile', 'data-sitekey': '1x00000000000000000000AA'}}, [el('input', {{name: 'cf-turnstile-response', value: 'stale-token'}})]));"
        );
        let mixed_probe = eval_dom_scan(&mixed_dom, Some(&vendor), "https://fixture.test/", true)?;
        let mut mixed_page = FakePage::new(json!([]));
        mixed_page.main = Mutex::new(VecDeque::from([mixed_probe]));
        mixed_page.frames.push(frame(
            "cf",
            "https://challenges.cloudflare.com/cdn-cgi/challenge-platform/h/g/turnstile/if/ov2/av0/rcv/id/1x00000000000000000000AA/light/normal",
        ));
        let mixed_detection = scan(&mixed_page).await?;
        assert!(mixed_detection.complete);
        assert_eq!(
            mixed_detection
                .challenges
                .iter()
                .find(|c| c.kind == CaptchaKind::Hcaptcha)
                .map(|c| c.state),
            Some(ChallengeState::WidgetOnly)
        );
        assert_eq!(
            mixed_detection
                .challenges
                .iter()
                .find(|c| c.kind == CaptchaKind::RecaptchaV3)
                .map(|c| c.state),
            Some(ChallengeState::WidgetOnly)
        );
        assert_eq!(
            mixed_detection
                .challenges
                .iter()
                .find(|c| c.kind == CaptchaKind::Turnstile)
                .map(|c| c.state),
            Some(ChallengeState::Active)
        );

        let mixed_driver = RecordingDriver {
            selected: Mutex::new(vec![]),
            solve_calls: AtomicU32::new(0),
        };
        let mixed_outcome = service
            .solve_with(
                &SolverPage(&mixed_page),
                PageId(2),
                CancellationToken::new(),
                false,
                Instant::now() + Duration::from_secs(2),
                &mixed_driver,
            )
            .await
            .map_err(|e| anyhow::anyhow!("{e:?}"))?;
        assert_eq!(mixed_driver.solve_calls.load(Ordering::Relaxed), 1);
        assert_eq!(
            *mixed_driver
                .selected
                .lock()
                .map_err(|e| anyhow::anyhow!("{e}"))?,
            vec![CaptchaKind::Turnstile]
        );
        assert_eq!(
            (
                mixed_outcome.status,
                mixed_outcome.reason,
                mixed_outcome.kind
            ),
            (
                SolveStatus::TokenApplied,
                SolveReason::AwaitingSubmit,
                Some(CaptchaKind::Turnstile)
            )
        );
        Ok(())
    }

    #[test]
    fn tests_that_widget_merge_ranks_active_over_unknown_over_widget_only() {
        for (a, b, expected) in [
            (
                ChallengeState::Active,
                ChallengeState::Unknown,
                ChallengeState::Active,
            ),
            (
                ChallengeState::Unknown,
                ChallengeState::Active,
                ChallengeState::Active,
            ),
            (
                ChallengeState::Active,
                ChallengeState::WidgetOnly,
                ChallengeState::Active,
            ),
            (
                ChallengeState::WidgetOnly,
                ChallengeState::Active,
                ChallengeState::Active,
            ),
            (
                ChallengeState::Unknown,
                ChallengeState::WidgetOnly,
                ChallengeState::Unknown,
            ),
            (
                ChallengeState::WidgetOnly,
                ChallengeState::Unknown,
                ChallengeState::Unknown,
            ),
            (
                ChallengeState::WidgetOnly,
                ChallengeState::WidgetOnly,
                ChallengeState::WidgetOnly,
            ),
        ] {
            let mut left = Widget::new(CaptchaKind::Turnstile);
            left.challenge.state = a;
            let mut right = Widget::new(CaptchaKind::Turnstile);
            right.challenge.state = b;
            left.merge(right);
            assert_eq!(left.challenge.state, expected, "{a:?} + {b:?}");
        }
    }

    #[tokio::test]
    async fn tests_that_unanswered_active_widget_is_ordered_before_answered_one()
    -> anyhow::Result<()> {
        let vendor = Vendor {
            complete: true,
            ..Vendor::default()
        };
        let assert_no_hint_on_wire = |challenges: &[Challenge]| -> anyhow::Result<()> {
            for challenge in challenges {
                let wire = serde_json::to_value(challenge)?;
                let object = wire
                    .as_object()
                    .ok_or_else(|| anyhow::anyhow!("challenge did not serialize as an object"))?;
                assert!(!object.contains_key("hasResponse"), "{wire}");
                assert!(!object.contains_key("has_response"), "{wire}");
            }
            Ok(())
        };

        // Two reCAPTCHA v2 widgets: the checked one is first in the DOM, with or without a token
        // in its response field; the unchecked one must be ordered first while both stay Active.
        let anchor_a = "https://www.google.com/recaptcha/api2/anchor?k=key-a&cb=first";
        let anchor_b = "https://www.google.com/recaptcha/api2/anchor?k=key-b&cb=second";
        let checked_probe = eval_dom_scan(
            r#"roots.push(el('span', {id: 'recaptcha-anchor', 'aria-checked': 'true'}));"#,
            None,
            anchor_a,
            false,
        )?;
        let unchecked_probe = eval_dom_scan(
            r#"roots.push(el('span', {id: 'recaptcha-anchor', 'aria-checked': 'false'}));"#,
            None,
            anchor_b,
            false,
        )?;
        for token_a in ["", "stale-recaptcha-token"] {
            let dom = format!(
                r#"
roots.push(el('div', {{class: 'g-recaptcha', 'data-sitekey': 'key-a'}}, [
    el('iframe', {{src: '{anchor_a}'}}),
    el('textarea', {{name: 'g-recaptcha-response', value: '{token_a}'}})
]));
roots.push(el('div', {{class: 'g-recaptcha', 'data-sitekey': 'key-b'}}, [
    el('iframe', {{src: '{anchor_b}'}}),
    el('textarea', {{name: 'g-recaptcha-response', value: ''}})
]));
"#
            );
            let main_probe = eval_dom_scan(&dom, Some(&vendor), "https://fixture.test/", true)?;
            let mut page = FakePage::new(json!([]));
            page.main = Mutex::new(VecDeque::from([main_probe]));
            page.frames
                .extend([frame("anchor-a", anchor_a), frame("anchor-b", anchor_b)]);
            page.frame_results
                .insert("anchor-a".into(), checked_probe.clone());
            page.frame_results
                .insert("anchor-b".into(), unchecked_probe.clone());
            let result = scan(&page).await?;
            assert!(result.complete, "token_a={token_a}");
            assert_eq!(result.challenges.len(), 2, "token_a={token_a}");
            assert_eq!(result.challenges[0].state, ChallengeState::Active);
            assert_eq!(result.challenges[1].state, ChallengeState::Active);
            assert_eq!(result.challenges[0].sitekey.as_deref(), Some("key-b"));
            assert_eq!(result.challenges[1].sitekey.as_deref(), Some("key-a"));
            assert_no_hint_on_wire(&result.challenges)?;
        }

        // Two Turnstile widgets: the one with a filled response field is first in the DOM; the
        // empty one must be ordered first while both stay Active.
        let ts_a = "https://challenges.cloudflare.com/cdn-cgi/challenge-platform/h/g/turnstile/if/ov2/av0/rcv/a1/1x00000000000000000000AA/light/normal";
        let ts_b = "https://challenges.cloudflare.com/cdn-cgi/challenge-platform/h/g/turnstile/if/ov2/av0/rcv/b2/1x00000000000000000000BB/light/normal";
        let turnstile_dom = format!(
            r#"
roots.push(el('div', {{class: 'cf-turnstile', 'data-sitekey': '1x00000000000000000000AA'}}, [
    el('iframe', {{src: '{ts_a}'}}),
    el('input', {{name: 'cf-turnstile-response', value: 'stale-turnstile-token'}})
]));
roots.push(el('div', {{class: 'cf-turnstile', 'data-sitekey': '1x00000000000000000000BB'}}, [
    el('iframe', {{src: '{ts_b}'}}),
    el('input', {{name: 'cf-turnstile-response', value: ''}})
]));
"#
        );
        let main_probe =
            eval_dom_scan(&turnstile_dom, Some(&vendor), "https://fixture.test/", true)?;
        let mut page = FakePage::new(json!([]));
        page.main = Mutex::new(VecDeque::from([main_probe]));
        page.frames
            .extend([frame("cf-a", ts_a), frame("cf-b", ts_b)]);
        let result = scan(&page).await?;
        assert!(result.complete);
        assert_eq!(result.challenges.len(), 2);
        assert_eq!(result.challenges[0].state, ChallengeState::Active);
        assert_eq!(result.challenges[1].state, ChallengeState::Active);
        assert_eq!(
            result.challenges[0].sitekey.as_deref(),
            Some("1x00000000000000000000BB")
        );
        assert_eq!(
            result.challenges[1].sitekey.as_deref(),
            Some("1x00000000000000000000AA")
        );
        assert_no_hint_on_wire(&result.challenges)?;

        // One widget holding a response stays Active and remains first even alongside a passive
        // WidgetOnly script marker.
        for with_passive in [false, true] {
            let mut single_dom = format!(
                r#"
roots.push(el('div', {{class: 'cf-turnstile', 'data-sitekey': '1x00000000000000000000AA'}}, [
    el('iframe', {{src: '{ts_a}'}}),
    el('input', {{name: 'cf-turnstile-response', value: 'stale-turnstile-token'}})
]));
"#
            );
            if with_passive {
                single_dom.push_str(
                    "roots.push(el('script', {src: 'https://js.hcaptcha.com/1/api.js'}));\n",
                );
            }
            let main_probe =
                eval_dom_scan(&single_dom, Some(&vendor), "https://fixture.test/", true)?;
            let mut page = FakePage::new(json!([]));
            page.main = Mutex::new(VecDeque::from([main_probe]));
            page.frames.push(frame("cf-a", ts_a));
            let result = scan(&page).await?;
            assert!(result.complete, "with_passive={with_passive}");
            assert_eq!(result.challenges[0].kind, CaptchaKind::Turnstile);
            assert_eq!(result.challenges[0].state, ChallengeState::Active);
            assert_no_hint_on_wire(&result.challenges)?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_hidden_explicit_turnstile_is_widget_only_and_visible_is_active()
    -> anyhow::Result<()> {
        let vendor = Vendor {
            complete: true,
            ..Vendor::default()
        };
        let ts_url = "https://challenges.cloudflare.com/cdn-cgi/challenge-platform/h/g/turnstile/if/ov2/av0/rcv/id/1x00000000000000000000AA/light/normal";
        let zero_rect = Rect {
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 0.0,
        };

        for token in ["", "stale-turnstile-token"] {
            for (label, container_opts, frame_opts, frame_rect, expected_state) in [
                (
                    "hidden-display-none",
                    "{hidden: true}",
                    "{hidden: true}",
                    Some(zero_rect),
                    ChallengeState::WidgetOnly,
                ),
                (
                    "hidden-zero-size",
                    "{zeroSize: true}",
                    "{zeroSize: true}",
                    Some(zero_rect),
                    ChallengeState::WidgetOnly,
                ),
                (
                    "visible",
                    "{}",
                    "{}",
                    Some(Rect {
                        x: 20.0,
                        y: 30.0,
                        width: 300.0,
                        height: 65.0,
                    }),
                    ChallengeState::Active,
                ),
            ] {
                let dom = format!(
                    r#"
roots.push(el('div', {{id: 'box'}}, [
    el('iframe', {{src: '{ts_url}'}}, [], {frame_opts}),
    el('input', {{name: 'cf-turnstile-response', value: '{token}'}}, [], {{hidden: true}})
], {container_opts}));
"#
                );
                let main_probe = eval_dom_scan(&dom, Some(&vendor), "https://fixture.test/", true)?;
                let mut page = FakePage::new(json!([]));
                page.main = Mutex::new(VecDeque::from([main_probe]));
                let mut cf_frame = frame("cf", ts_url);
                cf_frame.rect = frame_rect;
                page.frames.push(cf_frame);
                let result = scan(&page).await?;
                assert!(result.complete, "{label}, token={token}");
                assert_eq!(
                    result.challenges.len(),
                    1,
                    "{label}, token={token}: {:?}",
                    result.challenges
                );
                assert_eq!(
                    result.challenges[0].kind,
                    CaptchaKind::Turnstile,
                    "{label}, token={token}"
                );
                assert_eq!(
                    result.challenges[0].state, expected_state,
                    "{label}, token={token}"
                );
                assert!(
                    result
                        .challenges
                        .iter()
                        .all(|c| c.state != ChallengeState::Unknown),
                    "{label}, token={token}: {:?}",
                    result.challenges
                );
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_incomplete_frame_scan_preserves_active_recaptcha_and_never_claims_none()
    -> anyhow::Result<()> {
        use std::sync::atomic::{AtomicU32, Ordering};

        use browseros_core::PageId;
        use tokio_util::sync::CancellationToken;

        use crate::{
            CaptchaSolver, SolveCtx, SolveDriver,
            config::CaptchaConfig,
            events::CaptchaEventBus,
            providers::{CaptchaBackend, ProviderChain},
            types::{Attempts, FlowResult, SolveMethod, SolveReason, SolveStatus},
        };

        struct SolverPage<'a>(&'a FakePage);
        impl CaptchaPage for SolverPage<'_> {
            async fn eval_main(&self, expression: &str) -> Result<Value, PageError> {
                if expression == "navigator.userAgent" {
                    return Ok(json!("fake-agent"));
                }
                self.0.eval_main(expression).await
            }
            async fn scan_dom(
                &self,
                frame: Option<&FrameRef>,
                function: &str,
            ) -> Result<Value, PageError> {
                self.0.scan_dom(frame, function).await
            }
            async fn frames(&self) -> Result<Vec<FrameRef>, PageError> {
                self.0.frames().await
            }
            async fn scan_frames(&self, budget: Option<Duration>) -> Result<FrameList, PageError> {
                self.0.scan_frames(budget).await
            }
            async fn frame_parent_ids(
                &self,
            ) -> Result<std::collections::HashMap<String, String>, PageError> {
                self.0.frame_parent_ids().await
            }
            async fn eval_in_frame(
                &self,
                frame: &FrameRef,
                expression: &str,
            ) -> Result<Value, PageError> {
                self.0.eval_in_frame(frame, expression).await
            }
            async fn eval_in_frame_main(
                &self,
                frame: &FrameRef,
                expression: &str,
            ) -> Result<Value, PageError> {
                self.0.eval_in_frame_main(frame, expression).await
            }
            async fn document(&self) -> Result<DocumentId, PageError> {
                self.0.document().await
            }
            async fn click_at(&self, x: f64, y: f64) -> Result<(), PageError> {
                self.0.click_at(x, y).await
            }
            async fn screenshot_clip(&self, rect: Rect) -> Result<String, PageError> {
                self.0.screenshot_clip(rect).await
            }
            async fn query_rect_in_frame(
                &self,
                frame: &FrameRef,
                selector: &str,
            ) -> Result<Option<Rect>, PageError> {
                self.0.query_rect_in_frame(frame, selector).await
            }
        }

        struct RecordingDriver {
            solve_calls: AtomicU32,
        }
        impl SolveDriver for RecordingDriver {
            async fn detect<P: CaptchaPage>(&self, page: &P) -> Result<Detection, PageError> {
                detect(page, Duration::from_secs(2)).await
            }
            async fn solve<P: CaptchaPage, B: CaptchaBackend>(
                &self,
                _: &SolveCtx<'_, P, B>,
                challenge: &Challenge,
            ) -> FlowResult {
                self.solve_calls.fetch_add(1, Ordering::Relaxed);
                assert_eq!(challenge.kind, CaptchaKind::RecaptchaV2);
                assert_eq!(challenge.state, ChallengeState::Active);
                FlowResult {
                    status: SolveStatus::Solved,
                    method: SolveMethod::Checkbox,
                    reason: SolveReason::CheckboxPassed,
                    attempts: Attempts {
                        checkbox: 1,
                        ..Default::default()
                    },
                    paid_tasks: 0,
                    provider: None,
                    cost_usd: 0.0,
                    callback_ran: false,
                    message: "solved".into(),
                }
            }
        }

        let service = CaptchaSolver {
            providers: ProviderChain::new(&CaptchaConfig::default()),
            reservations: Default::default(),
            events: CaptchaEventBus::new(),
            forced_method: None,
        };

        // 1. Partial frame scan + readable active reCAPTCHA -> Active detected, complete == false,
        //    and CaptchaSolver solves it instead of returning ScanIncomplete.
        let mut active_page = FakePage::recaptcha(false);
        active_page.frames_complete = false;
        let detection = scan(&active_page).await?;
        assert!(!detection.complete);
        assert_eq!(detection.outcome, ScanOutcome::Detected);
        assert_eq!(detection.challenges.len(), 1);
        assert_eq!(detection.challenges[0].kind, CaptchaKind::RecaptchaV2);
        assert_eq!(detection.challenges[0].state, ChallengeState::Active);

        let driver = RecordingDriver {
            solve_calls: AtomicU32::new(0),
        };
        let outcome = service
            .solve_with(
                &SolverPage(&active_page),
                PageId(1),
                CancellationToken::new(),
                false,
                Instant::now() + Duration::from_secs(2),
                &driver,
            )
            .await
            .map_err(|e| anyhow::anyhow!("{e:?}"))?;
        assert_eq!(driver.solve_calls.load(Ordering::Relaxed), 1);
        assert_eq!(
            (outcome.status, outcome.reason),
            (SolveStatus::Solved, SolveReason::CheckboxPassed)
        );

        // 2. Partial frame scan + no CAPTCHA -> complete == false, ScanOutcome::Unknown, and
        //    CaptchaSolver returns ScanIncomplete (never NoCaptcha).
        let mut empty_page = FakePage::new(json!([]));
        empty_page.frames_complete = false;
        let detection = scan(&empty_page).await?;
        assert!(!detection.complete);
        assert_eq!(detection.outcome, ScanOutcome::Unknown);
        assert!(detection.challenges.is_empty());

        let empty_driver = RecordingDriver {
            solve_calls: AtomicU32::new(0),
        };
        let empty_outcome = service
            .solve_with(
                &SolverPage(&empty_page),
                PageId(2),
                CancellationToken::new(),
                false,
                Instant::now() + Duration::from_secs(2),
                &empty_driver,
            )
            .await
            .map_err(|e| anyhow::anyhow!("{e:?}"))?;
        assert_eq!(empty_driver.solve_calls.load(Ordering::Relaxed), 0);
        assert_eq!(
            (empty_outcome.status, empty_outcome.reason),
            (SolveStatus::Failed, SolveReason::ScanIncomplete)
        );

        // 3. Fatal errors from `scan_frames` still abort detection immediately.
        for fatal in [PageError::Closed, PageError::Cancelled] {
            let mut fatal_page = FakePage::new(json!([]));
            fatal_page.frames_error = Some(fatal.clone());
            assert_eq!(scan(&fatal_page).await, Err(fatal));
        }

        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_a_hung_sibling_frame_in_scan_dom_does_not_starve_recaptcha_anchor()
    -> Result<(), PageError> {
        let mut page = FakePage::recaptcha(false);
        let hung = frame("hung-ad", "https://ads.example.test/stuck");
        let anchor = page.frames.remove(0);
        // Place the hung sibling BEFORE the reCAPTCHA anchor so a sequential scan_dom loop would
        // burn the remaining detect budget and leave the anchor unprobed (`Unknown`).
        page.frames = vec![hung.clone(), anchor];
        page.frame_delays
            .insert(hung.frame_id.clone(), Duration::from_secs(10));

        let result = detect(&page, Duration::from_secs(2)).await?;
        // The hung frame is an ad, outside every CAPTCHA host: the scan stays complete.
        assert!(result.complete);
        assert_eq!(result.outcome, ScanOutcome::Detected);
        assert_eq!(result.challenges.len(), 1);
        assert_eq!(result.challenges[0].kind, CaptchaKind::RecaptchaV2);
        assert_eq!(result.challenges[0].state, ChallengeState::Active);
        assert_eq!(
            result.challenges[0]
                .frame
                .as_ref()
                .map(|f| f.frame_id.as_str()),
            Some("anchor")
        );
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_an_open_bframe_promotes_matching_recaptcha_v3_widget_preserving_metadata()
    -> Result<(), PageError> {
        let anchor_url =
            "https://www.google.com/recaptcha/enterprise/anchor?k=ent-key&size=invisible&sa=login";
        let bframe_url = "https://www.google.com/recaptcha/enterprise/bframe?hl=en&k=ent-key";
        let mut badge = widget("recaptcha_v3", "widget_only");
        badge["sitekey"] = json!("ent-key");
        badge["invisible"] = json!(true);
        badge["enterprise"] = json!(true);
        badge["callback"] = json!("<inline>");
        badge["action"] = json!("login");
        badge["recaptchaS"] = json!("s-token");
        let mut main = probe(json!([badge]));
        main["frames"] = json!([
            {"url": anchor_url, "visible": false},
            {"url": bframe_url, "visible": true}
        ]);
        let mut page = FakePage::new(json!([]));
        page.main = Mutex::new(VecDeque::from([main]));
        page.frames = vec![frame("anchor", anchor_url), frame("tiles", bframe_url)];
        page.frame_result = Ok(
            json!({"widgets": [], "frames": [], "checked": false, "expired": false, "complete": true}),
        );

        let result = scan(&page).await?;
        assert!(result.complete);
        assert_eq!(result.outcome, ScanOutcome::Detected);
        assert_eq!(result.challenges.len(), 1);
        let challenge = &result.challenges[0];
        assert_eq!(challenge.kind, CaptchaKind::RecaptchaV2);
        assert_eq!(challenge.state, ChallengeState::Active);
        assert_eq!(challenge.sitekey.as_deref(), Some("ent-key"));
        assert!(challenge.invisible);
        assert!(challenge.enterprise);
        assert_eq!(challenge.callback.as_deref(), Some("<inline>"));
        assert_eq!(challenge.action.as_deref(), Some("login"));
        assert_eq!(challenge.recaptcha_s.as_deref(), Some("s-token"));
        assert_eq!(
            challenge.frame.as_ref().map(|f| f.frame_id.as_str()),
            Some("anchor")
        );
        assert_eq!(
            challenge
                .challenge_frame
                .as_ref()
                .map(|f| f.frame_id.as_str()),
            Some("tiles")
        );
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_a_slow_frame_outside_every_captcha_host_keeps_the_scan_complete()
    -> Result<(), PageError> {
        let mut page = FakePage::new(json!([widget("recaptcha_v3", "widget_only")]));
        let ad = frame("ad", "https://ads.example.test/slot");
        page.frames.push(ad.clone());
        page.frame_delays
            .insert(ad.frame_id.clone(), Duration::from_secs(3));
        let started = tokio::time::Instant::now();
        let result = detect(&page, Duration::from_secs(5)).await?;
        assert!(result.complete);
        assert_eq!(result.challenges.len(), 1);
        assert_eq!(result.challenges[0].kind, CaptchaKind::RecaptchaV3);
        assert_eq!(result.challenges[0].state, ChallengeState::WidgetOnly);
        // No longer than before: the slow frame still gets only its own child budget.
        assert!(started.elapsed() <= CHILD_SCAN_TIMEOUT + Duration::from_millis(50));
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_a_slow_frame_on_a_captcha_host_or_with_no_address_leaves_the_scan_incomplete()
    -> Result<(), PageError> {
        for url in [
            "https://www.google.com/recaptcha/api2/anchor?k=key",
            "https://www.recaptcha.net/recaptcha/enterprise/bframe?k=key",
            "https://challenges.cloudflare.com/cdn-cgi/challenge-platform/h/g/turnstile/if/ov2/av0/rcv/id/key/light/normal",
            "https://newassets.hcaptcha.com/captcha/v1/hcaptcha.html#frame=checkbox",
            "https://static.geetest.com/v4/index.html",
            "https://key.token.awswaf.com/captcha",
            "https://client-api.arkoselabs.com/fc/gc/",
            // Not committed yet: the frame may still load a CAPTCHA.
            "about:blank",
            "",
        ] {
            let mut page = FakePage::new(json!([widget("recaptcha_v3", "widget_only")]));
            let vendor = frame("vendor", url);
            page.frames.push(vendor.clone());
            page.frame_delays
                .insert(vendor.frame_id.clone(), Duration::from_secs(3));
            let result = detect(&page, Duration::from_secs(5)).await?;
            assert!(!result.complete, "{url}");
        }
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_a_slow_captcha_frame_inside_a_slow_plain_frame_leaves_the_scan_incomplete()
    -> Result<(), PageError> {
        let mut page = FakePage::new(json!([widget("recaptcha_v3", "widget_only")]));
        let outer = frame("login", "https://auth.example.test/embed");
        let inner = frame(
            "anchor",
            "https://www.google.com/recaptcha/api2/anchor?k=key",
        );
        page.frames.extend([outer.clone(), inner.clone()]);
        page.parent_ids
            .insert(inner.frame_id.clone(), outer.frame_id.clone());
        for id in [&outer.frame_id, &inner.frame_id] {
            page.frame_delays.insert(id.clone(), Duration::from_secs(3));
        }
        let result = detect(&page, Duration::from_secs(5)).await?;
        assert!(!result.complete);
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_a_page_with_no_known_captcha_and_a_slow_frame_is_never_clear()
    -> Result<(), PageError> {
        let mut page = FakePage::new(json!([]));
        let unknown = frame(
            "check",
            "https://geo.captcha-delivery.com/captcha/?initialCid=x",
        );
        page.frames.push(unknown.clone());
        page.frame_delays
            .insert(unknown.frame_id.clone(), Duration::from_secs(3));
        let result = detect(&page, Duration::from_secs(5)).await?;
        assert!(!result.complete);
        assert_eq!(result.outcome, ScanOutcome::Unknown);
        Ok(())
    }
}
