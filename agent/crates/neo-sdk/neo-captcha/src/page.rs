use std::{
    collections::{HashMap, HashSet, VecDeque},
    future::Future,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use browseros_cdp::CdpError;
use browseros_core::{
    BrowserView, CoreError, FrameId, PageId, PageJs, ProtocolSession, TargetError,
    input::{ClickOptions, Point},
    page_js,
    screenshot::{ScreenshotCaptureOptions, ScreenshotFormat, Viewport},
};
use futures_util::{
    future::BoxFuture,
    stream::{FuturesUnordered, StreamExt},
};
use serde_json::{Value, json};
use tokio::{sync::Mutex, time::Instant};

use super::types::{DocumentId, FrameRef, PageError, Rect};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(3);
/// Chromium-side limit on one widget evaluation, inside the request timeout above.
const EVAL_TIMEOUT: Duration = Duration::from_secs(2);
/// Per-child-iframe inspection timeout during frame enumeration so a hung third-party or ad
/// iframe cannot starve readable sibling iframes past a caller's detection budget.
const CHILD_FRAME_TIMEOUT: Duration = Duration::from_millis(750);
/// Maximum concurrent child iframe inspections / child OOPIF DOM reads during frame enumeration.
const MAX_CONCURRENT_CHILD_FRAMES: usize = 16;
// Turnstile overlays a transparent input on its visible checkbox.
const VISIBLE_RECT: &str = r"function(selector) {
    for (const element of this.querySelectorAll(selector)) {
        const r = element.getBoundingClientRect();
        if (r.width > 0 && r.height > 0 && element.checkVisibility({checkVisibilityCSS:true}))
            return {x:r.x,y:r.y,width:r.width,height:r.height};
    }
    return null;
}";

/// Closed shadow roots one document hands its DOM scan; the rest are reported as truncated.
const MAX_CLOSED_ROOTS: usize = 64;
/// Leaves a closed root in the DOM world's own global until the scan in the same world takes it.
const MARK: &str = "function(nonce) { const k = '__browserosCaptchaRoots'; let m = globalThis[k]; if (!m || m.nonce !== nonce) m = globalThis[k] = {nonce, roots: []}; m.roots.push(this); return true; }";

/// Takes and deletes the marks, and refuses a document other than the one that was marked.
fn marked_scan(nonce: &str, count: usize, truncated: bool, function: &str) -> String {
    let nonce = Value::String(nonce.to_owned());
    format!(
        "(() => {{ const k = '__browserosCaptchaRoots', m = globalThis[k]; delete globalThis[k]; const roots = m && m.nonce === {nonce} ? m.roots : []; if (roots.length !== {count}) return {{stale: true}}; return (\n{function}\n)(roots, {truncated}); }})()"
    )
}

fn scan_nonce() -> String {
    ulid::Ulid::new().to_string()
}

/// Enumerated frames together with whether every child iframe on the page could be inspected.
#[derive(Debug, Clone, PartialEq)]
pub struct FrameList {
    pub frames: Vec<FrameRef>,
    pub complete: bool,
}

pub trait CaptchaPage: Send + Sync {
    fn eval_main(&self, expression: &str) -> impl Future<Output = Result<Value, PageError>> + Send;
    /// Hidden and zero-size frames retain their measured rect; callers must not click or capture them.
    fn frames(&self) -> impl Future<Output = Result<Vec<FrameRef>, PageError>> + Send;
    /// Enumerates frames along with whether every child iframe was readable. When `budget` is
    /// `Some`, child enumeration stops waiting on slow or hung children once that budget elapses,
    /// returning readable frames with `complete == false`.
    fn scan_frames(
        &self,
        _budget: Option<Duration>,
    ) -> impl Future<Output = Result<FrameList, PageError>> + Send {
        async {
            Ok(FrameList {
                frames: self.frames().await?,
                complete: true,
            })
        }
    }
    fn frame_parent_ids(
        &self,
    ) -> impl Future<Output = Result<HashMap<String, String>, PageError>> + Send {
        async { Ok(HashMap::new()) }
    }
    fn eval_in_frame(
        &self,
        frame: &FrameRef,
        expression: &str,
    ) -> impl Future<Output = Result<Value, PageError>> + Send;
    fn eval_in_frame_main(
        &self,
        _frame: &FrameRef,
        _expression: &str,
    ) -> impl Future<Output = Result<Value, PageError>> + Send {
        std::future::ready(Err(bad("main-world frame evaluation unavailable")))
    }
    /// Detection's DOM probe of one document; `None` is the top document. `function` is a
    /// JavaScript function expression, called once as `function(closedRoots, truncated)` in this
    /// adapter's DOM world for that document. `closedRoots` are the document's closed shadow
    /// roots, which script cannot reach by itself; `truncated` says some were left out.
    /// Never another world: a document that cannot run it there is an error.
    fn scan_dom(
        &self,
        _frame: Option<&FrameRef>,
        _function: &str,
    ) -> impl Future<Output = Result<Value, PageError>> + Send {
        std::future::ready(Err(bad("DOM scan unavailable")))
    }
    fn click_at(&self, x: f64, y: f64) -> impl Future<Output = Result<(), PageError>> + Send;
    fn screenshot_clip(&self, rect: Rect)
    -> impl Future<Output = Result<String, PageError>> + Send;
    fn document(&self) -> impl Future<Output = Result<DocumentId, PageError>> + Send;
    /// Cookie names applicable to this URL. Values stay inside the browser adapter.
    fn cookie_names(
        &self,
        _url: &str,
    ) -> impl Future<Output = Result<Vec<String>, PageError>> + Send {
        std::future::ready(Err(bad("cookie names unavailable")))
    }
    /// Viewport rect (top-level CSS px) of the first visible element matching a CSS selector
    /// inside `frame`, searching through closed shadow roots (CDP DOM.getDocument pierce).
    /// None when nothing visible matches.
    fn query_rect_in_frame(
        &self,
        frame: &FrameRef,
        selector: &str,
    ) -> impl Future<Output = Result<Option<Rect>, PageError>> + Send;
}

/// Where detection's DOM scripts run. Captured once per [`LivePage`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DomWorld {
    /// BrowserOS's isolated world, strictly (`PageJs::isolated_only`).
    Isolated,
    /// The page's own world: only under the host's `scripts.isolated_world = false` opt-out.
    Page,
}

pub struct LivePage {
    pub view: BrowserView,
    pub page: PageId,
    last_point: Mutex<(f64, f64)>,
    frame_parents: Mutex<HashMap<String, String>>,
    /// Frame sessions the latest frame list resolved.
    frame_sessions: Mutex<HashMap<String, (ProtocolSession, ProtocolSession)>>,
    /// Set when the latest frame enumeration encountered an unresponsive child iframe so clicks
    /// jump directly to the verified target instead of sweeping intermediate hover points across
    /// a hung OOPIF.
    unresponsive_child_frame: AtomicBool,
    dom: DomWorld,
}

impl LivePage {
    pub fn new(view: BrowserView, page: PageId) -> Self {
        let dom = if page_js::isolated_world_enabled() {
            DomWorld::Isolated
        } else {
            DomWorld::Page
        };
        Self::with_dom_world(view, page, dom)
    }
    pub(crate) fn with_dom_world(view: BrowserView, page: PageId, dom: DomWorld) -> Self {
        Self {
            view,
            page,
            last_point: Mutex::new((0.0, 0.0)),
            frame_parents: Mutex::new(HashMap::new()),
            frame_sessions: Mutex::new(HashMap::new()),
            unresponsive_child_frame: AtomicBool::new(false),
            dom,
        }
    }
    fn dom_js<'a>(&self, session: &'a ProtocolSession) -> PageJs<'a> {
        match self.dom {
            DomWorld::Isolated => PageJs::isolated_only(session),
            DomWorld::Page => PageJs::page_world(session),
        }
    }
    async fn top(&self) -> Result<ProtocolSession, PageError> {
        Ok(browser(self.view.page_session(self.page.clone()))
            .await?
            .session)
    }
    async fn frame_operation<T>(
        &self,
        future: impl Future<Output = Result<T, PageError>>,
    ) -> Result<T, PageError> {
        match future.await {
            Err(PageError::Closed) => {
                browser(self.view.page(self.page.clone())).await?;
                send(&self.top().await?, "Page.getFrameTree", json!({})).await?;
                Err(bad("Frame is no longer available"))
            }
            result => result,
        }
    }
    async fn frame(&self, id: &str) -> Result<ProtocolSession, PageError> {
        browser(
            self.view
                .frame_session(self.page.clone(), FrameId(id.to_owned())),
        )
        .await
    }
    /// `id`'s document on `session`: the session's own root, or a same-process frame's subtree.
    async fn frame_document(
        &self,
        session: &ProtocolSession,
        id: &str,
    ) -> Result<Value, PageError> {
        let tree = send(session, "Page.getFrameTree", json!({})).await?;
        if tree["frameTree"]["frame"]["id"] == id {
            let mut dom = send(
                session,
                "DOM.getDocument",
                json!({"depth":-1,"pierce":true}),
            )
            .await?;
            return Ok(dom["root"].take());
        }
        let owner = send(session, "DOM.getFrameOwner", json!({"frameId": id})).await?;
        let mut node = send(
            session,
            "DOM.describeNode",
            json!({"backendNodeId": owner["backendNodeId"], "depth":-1, "pierce":true}),
        )
        .await?;
        node["node"]
            .get_mut("contentDocument")
            .map(Value::take)
            .ok_or_else(|| bad("Frame document is unavailable"))
    }
    /// A child frame's session and document: from the session the latest frame list found it
    /// in, admitted again from that list's parent when it was replaced or moved to another
    /// process since, else looked up by id. Never the whole page per frame.
    async fn child_frame(&self, id: &str) -> Result<(ProtocolSession, Value), PageError> {
        let listed = self.frame_sessions.lock().await.get(id).cloned();
        let Some((parent, listed)) = listed else {
            let session = self.frame(id).await?;
            let document = self.frame_document(&session, id).await?;
            return Ok((session, document));
        };
        match self.frame_document(&listed, id).await {
            Err(PageError::Browser(_)) => {
                let session = browser(self.view.child_frame_session(
                    self.page.clone(),
                    &parent,
                    FrameId(id.to_owned()),
                ))
                .await?;
                let document = self.frame_document(&session, id).await?;
                self.frame_sessions
                    .lock()
                    .await
                    .insert(id.to_owned(), (parent, session.clone()));
                Ok((session, document))
            }
            read => Ok((listed, read?)),
        }
    }
    async fn inspect_child_frame(
        &self,
        parent: &ProtocolSession,
        origin: Option<Rect>,
        id: String,
        deadline: Instant,
    ) -> Result<(FrameRef, Option<ProtocolSession>), PageError> {
        tokio::time::timeout_at(
            deadline,
            self.frame_operation(async {
                // From the parent this list already holds: a lookup by id alone reads the
                // whole page again, and on a large page those reads outlast the child timeout.
                let session = browser(self.view.child_frame_session(
                    self.page.clone(),
                    parent,
                    FrameId(id.clone()),
                ))
                .await?;
                self.frame_sessions
                    .lock()
                    .await
                    .insert(id.clone(), (parent.clone(), session.clone()));
                let tree = send(&session, "Page.getFrameTree", json!({})).await?;
                let frame = find_frame(&tree["frameTree"], &id)
                    .ok_or_else(|| bad("Frame missing from its session tree"))?;
                let url = text(frame, "url")?;
                let measured = async {
                    let owner = send(parent, "DOM.getFrameOwner", json!({"frameId": id})).await?;
                    let model = send(
                        parent,
                        "DOM.getBoxModel",
                        json!({"backendNodeId": owner["backendNodeId"]}),
                    )
                    .await?;
                    quad_rect(&model["model"]["content"])
                }
                .await;
                let rect = match measured {
                    // CDP quads are relative to the session root, including same-process nesting.
                    Ok(local) => origin.map(|origin| translate(local, origin)),
                    Err(PageError::Browser(_)) => None,
                    Err(error) => return Err(error),
                };
                let next_oopif = (!session.same_session(parent)).then_some(session);
                Ok((
                    FrameRef {
                        frame_id: id,
                        url,
                        rect,
                    },
                    next_oopif,
                ))
            }),
        )
        .await
        .map_err(|_| PageError::Timeout)?
    }
    async fn scan_oopif_dom(
        &self,
        session: &ProtocolSession,
        deadline: Instant,
    ) -> Result<Value, PageError> {
        tokio::time::timeout_at(
            deadline,
            self.frame_operation(async {
                let dom = send(
                    session,
                    "DOM.getDocument",
                    json!({"depth":-1,"pierce":true}),
                )
                .await?;
                dom.get("root")
                    .filter(|root| root.is_object())
                    .cloned()
                    .ok_or_else(|| bad("Missing child document root"))
            }),
        )
        .await
        .map_err(|_| PageError::Timeout)?
    }
    fn run_child_work(
        &self,
        work: ChildWork,
        deadline: Instant,
    ) -> BoxFuture<'_, Result<ChildOutcome, PageError>> {
        Box::pin(async move {
            match work {
                ChildWork::Inspect {
                    order,
                    parent,
                    origin,
                    id,
                } => {
                    let (frame, next_oopif) = self
                        .inspect_child_frame(&parent, origin, id, deadline)
                        .await?;
                    Ok(ChildOutcome::Inspected {
                        order,
                        frame,
                        next_oopif,
                    })
                }
                ChildWork::ScanOopif {
                    order,
                    session,
                    origin,
                    frame_id,
                } => {
                    let root = self.scan_oopif_dom(&session, deadline).await?;
                    Ok(ChildOutcome::ScannedOopif {
                        order,
                        session,
                        origin,
                        frame_id,
                        root,
                    })
                }
            }
        })
    }
    async fn enumerate_frames(&self, budget: Option<Duration>) -> Result<FrameList, PageError> {
        let child_deadline = budget.map(|budget| Instant::now() + budget);
        let top = self.top().await?;
        let tree = send(&top, "Page.getFrameTree", json!({})).await?;
        let main = &tree["frameTree"]["frame"];
        let viewport = self
            .eval_main("({width:innerWidth,height:innerHeight})")
            .await?;
        let origin = Rect {
            x: 0.0,
            y: 0.0,
            width: number(&viewport, "width")?,
            height: number(&viewport, "height")?,
        };
        let root_id = text(main, "id")?;
        let root_frame = FrameRef {
            frame_id: root_id.clone(),
            url: text(main, "url")?,
            rect: Some(origin),
        };
        let top_dom = send(&top, "DOM.getDocument", json!({"depth":-1,"pierce":true})).await?;
        self.frame_sessions.lock().await.clear();

        let mut seen_frames = HashSet::from([root_id.clone()]);
        let mut seen_sessions = HashSet::from([top.session_id().cloned()]);
        let mut parents = HashMap::new();
        collect_frame_parents(&top_dom["root"], &root_id, &mut parents);
        let mut owners = Vec::new();
        collect_owners(&top_dom["root"], &mut owners);

        let mut queued = VecDeque::new();
        for (idx, id) in owners.into_iter().enumerate() {
            if seen_frames.insert(id.clone()) {
                queued.push_back(ChildWork::Inspect {
                    order: vec![idx],
                    parent: top.clone(),
                    origin: Some(origin),
                    id,
                });
            }
        }

        let mut discovered: Vec<(Vec<usize>, FrameRef)> = Vec::new();
        let mut active: FuturesUnordered<BoxFuture<'_, Result<ChildOutcome, PageError>>> =
            FuturesUnordered::new();
        let mut complete = true;

        loop {
            if child_deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                if !queued.is_empty() {
                    complete = false;
                    queued.clear();
                }
            } else {
                while active.len() < MAX_CONCURRENT_CHILD_FRAMES
                    && let Some(work) = queued.pop_front()
                {
                    let task_deadline = match child_deadline {
                        Some(overall) => (Instant::now() + CHILD_FRAME_TIMEOUT).min(overall),
                        None => Instant::now() + CHILD_FRAME_TIMEOUT,
                    };
                    active.push(self.run_child_work(work, task_deadline));
                }
            }

            let Some(outcome) = active.next().await else {
                break;
            };

            match outcome {
                Ok(ChildOutcome::Inspected {
                    order,
                    frame,
                    next_oopif,
                }) => {
                    if let Some(session) = next_oopif
                        && seen_sessions.insert(session.session_id().cloned())
                    {
                        queued.push_back(ChildWork::ScanOopif {
                            order: order.clone(),
                            session,
                            origin: frame.rect,
                            frame_id: frame.frame_id.clone(),
                        });
                    }
                    discovered.push((order, frame));
                }
                Ok(ChildOutcome::ScannedOopif {
                    order,
                    session,
                    origin,
                    frame_id,
                    root,
                }) => {
                    collect_frame_parents(&root, &frame_id, &mut parents);
                    let mut child_owners = Vec::new();
                    collect_owners(&root, &mut child_owners);
                    for (idx, id) in child_owners.into_iter().enumerate() {
                        if seen_frames.insert(id.clone()) {
                            let mut child_order = order.clone();
                            child_order.push(idx);
                            queued.push_back(ChildWork::Inspect {
                                order: child_order,
                                parent: session.clone(),
                                origin,
                                id,
                            });
                        }
                    }
                }
                Err(error) if is_fatal_child_error(&error) => return Err(error),
                Err(_) => {
                    complete = false;
                }
            }
        }

        discovered.sort_by(|(a, _), (b, _)| a.len().cmp(&b.len()).then_with(|| a.cmp(b)));
        let mut result = Vec::with_capacity(1 + discovered.len());
        result.push(root_frame);
        result.extend(discovered.into_iter().map(|(_, frame)| frame));

        *self.frame_parents.lock().await = parents;
        self.unresponsive_child_frame
            .store(!complete, Ordering::Relaxed);
        Ok(FrameList {
            frames: result,
            complete,
        })
    }
}

enum ChildWork {
    Inspect {
        order: Vec<usize>,
        parent: ProtocolSession,
        origin: Option<Rect>,
        id: String,
    },
    ScanOopif {
        order: Vec<usize>,
        session: ProtocolSession,
        origin: Option<Rect>,
        frame_id: String,
    },
}

enum ChildOutcome {
    Inspected {
        order: Vec<usize>,
        frame: FrameRef,
        next_oopif: Option<ProtocolSession>,
    },
    ScannedOopif {
        order: Vec<usize>,
        session: ProtocolSession,
        origin: Option<Rect>,
        frame_id: String,
        root: Value,
    },
}

fn is_fatal_child_error(error: &PageError) -> bool {
    match error {
        PageError::Closed | PageError::Navigated | PageError::Cancelled => true,
        PageError::Timeout | PageError::Browser(_) => false,
    }
}

impl CaptchaPage for LivePage {
    /// The page world: widget probes read provider globals such as `turnstile` and `grecaptcha`.
    async fn eval_main(&self, expression: &str) -> Result<Value, PageError> {
        let top = self.top().await?;
        browser(
            PageJs::page_world(&top)
                .timeout(EVAL_TIMEOUT)
                .eval(expression),
        )
        .await
    }
    async fn frames(&self) -> Result<Vec<FrameRef>, PageError> {
        self.scan_frames(None).await.map(|list| list.frames)
    }
    async fn scan_frames(&self, budget: Option<Duration>) -> Result<FrameList, PageError> {
        Box::pin(self.enumerate_frames(budget)).await
    }
    async fn frame_parent_ids(&self) -> Result<HashMap<String, String>, PageError> {
        Ok(self.frame_parents.lock().await.clone())
    }
    async fn eval_in_frame(&self, frame: &FrameRef, expression: &str) -> Result<Value, PageError> {
        self.frame_operation(async {
            let (session, _) = self.child_frame(&frame.frame_id).await?;
            let frame_id = FrameId(frame.frame_id.clone());
            browser(
                PageJs::isolated(&session)
                    .in_frame(&frame_id)
                    .timeout(EVAL_TIMEOUT)
                    .eval(expression),
            )
            .await
        })
        .await
    }
    async fn eval_in_frame_main(
        &self,
        frame: &FrameRef,
        expression: &str,
    ) -> Result<Value, PageError> {
        self.frame_operation(async {
            let (session, document) = self.child_frame(&frame.frame_id).await?;
            let document = &document;
            // A function called on the frame's document runs in that document's page world,
            // where the provider's callbacks live.
            browser(PageJs::page_world(&session).call(
                node_id(document)?,
                &format!("function() {{ return ({expression}); }}"),
                &[],
            ))
            .await
        })
        .await
    }
    async fn scan_dom(&self, frame: Option<&FrameRef>, function: &str) -> Result<Value, PageError> {
        self.frame_operation(async {
            let (session, document, id) = match frame {
                Some(frame) => {
                    let (session, document) = self.child_frame(&frame.frame_id).await?;
                    (session, document, frame.frame_id.clone())
                }
                None => {
                    let session = self.top().await?;
                    let tree = send(&session, "Page.getFrameTree", json!({})).await?;
                    let root = text(&tree["frameTree"]["frame"], "id")?;
                    let mut dom = send(
                        &session,
                        "DOM.getDocument",
                        json!({"depth":-1,"pierce":true}),
                    )
                    .await?;
                    (session, dom["root"].take(), root)
                }
            };
            let document = &document;
            let mut roots = Vec::new();
            collect_shadow_roots(document, &mut roots);
            roots.retain(|root| root["shadowRootType"] == "closed");
            let mut truncated = roots.len() > MAX_CLOSED_ROOTS;
            let frame_id = FrameId(id);
            let nonce = scan_nonce();
            let mut marked = 0;
            for root in roots.into_iter().take(MAX_CLOSED_ROOTS) {
                let result = match node_id(root) {
                    Ok(node) => {
                        browser(self.dom_js(&session).in_frame(&frame_id).call::<bool>(
                            node,
                            MARK,
                            &[json!(nonce)],
                        ))
                        .await
                    }
                    Err(error) => Err(error),
                };
                match result {
                    Ok(true) => marked += 1,
                    Err(error @ (PageError::Closed | PageError::Cancelled)) => return Err(error),
                    Ok(false) | Err(_) => truncated = true,
                }
            }
            let value: Value = browser(
                self.dom_js(&session)
                    .in_frame(&frame_id)
                    .timeout(EVAL_TIMEOUT)
                    .eval(&marked_scan(&nonce, marked, truncated, function)),
            )
            .await?;
            if value["stale"] == true {
                return Err(bad("Document changed during the CAPTCHA scan"));
            }
            Ok(value)
        })
        .await
    }
    async fn click_at(&self, x: f64, y: f64) -> Result<(), PageError> {
        if !x.is_finite() || !y.is_finite() || x < 0.0 || y < 0.0 {
            return Err(bad("Invalid click point"));
        }
        let mut last = self.last_point.lock().await;
        let input = browser(self.view.input(self.page.clone())).await?;
        let humanlike_from =
            (!self.unresponsive_child_frame.load(Ordering::Relaxed)).then_some(Point {
                x: last.0,
                y: last.1,
            });
        browser(input.click_at(
            x,
            y,
            ClickOptions {
                humanlike_from,
                ..Default::default()
            },
        ))
        .await?;
        *last = (x, y);
        Ok(())
    }
    async fn screenshot_clip(&self, rect: Rect) -> Result<String, PageError> {
        if !valid_rect(rect) || rect.x < 0.0 || rect.y < 0.0 {
            return Err(bad("Invalid screenshot clip"));
        }
        let scroll = self.eval_main("({x:scrollX,y:scrollY})").await?;
        let capture = browser(self.view.screenshot(
            self.page.clone(),
            ScreenshotCaptureOptions {
                format: Some(ScreenshotFormat::Png),
                full_page: Some(false),
                annotate: Some(false),
                clip: Some(Viewport {
                    x: rect.x + number(&scroll, "x")?,
                    y: rect.y + number(&scroll, "y")?,
                    width: rect.width,
                    height: rect.height,
                    scale: 1.0,
                }),
                ..Default::default()
            },
        ))
        .await?;
        Ok(capture.data)
    }
    async fn document(&self) -> Result<DocumentId, PageError> {
        let tree = send(&self.top().await?, "Page.getFrameTree", json!({})).await?;
        let frame = &tree["frameTree"]["frame"];
        Ok(DocumentId {
            url: text(frame, "url")?,
            loader_id: text(frame, "loaderId")?,
        })
    }
    async fn cookie_names(&self, url: &str) -> Result<Vec<String>, PageError> {
        let reply = send(
            &self.top().await?,
            "Network.getCookies",
            json!({"urls": [url]}),
        )
        .await?;
        reply["cookies"]
            .as_array()
            .ok_or_else(|| bad("Missing cookies"))?
            .iter()
            .map(|cookie| text(cookie, "name"))
            .collect()
    }
    async fn query_rect_in_frame(
        &self,
        frame: &FrameRef,
        selector: &str,
    ) -> Result<Option<Rect>, PageError> {
        self.frame_operation(async {
            let origin = frame
                .rect
                .ok_or_else(|| bad("Frame viewport origin is unavailable"))?;
            if !valid_rect(origin) {
                return Ok(None);
            }
            let (session, document) = self.child_frame(&frame.frame_id).await?;
            let document = &document;
            let mut roots = vec![document];
            collect_shadow_roots(document, &mut roots);
            for root in roots {
                let value: Value = browser(PageJs::page_world(&session).call(
                    node_id(root)?,
                    VISIBLE_RECT,
                    &[json!(selector)],
                ))
                .await?;
                if !value.is_null() {
                    let rect: Rect =
                        serde_json::from_value(value).map_err(|error| bad(&error.to_string()))?;
                    if valid_rect(rect) {
                        return Ok(Some(translate(rect, origin)));
                    }
                }
            }
            Ok(None)
        })
        .await
    }
}

fn browser<T>(
    future: impl Future<Output = Result<T, CoreError>>,
) -> impl Future<Output = Result<T, PageError>> {
    // Box before constructing the async state so core futures do not inflate every caller.
    let future = Box::pin(future);
    async move {
        tokio::time::timeout(REQUEST_TIMEOUT, future)
            .await
            .map_err(|_| PageError::Timeout)?
            .map_err(page_error)
    }
}
async fn send(session: &ProtocolSession, method: &str, params: Value) -> Result<Value, PageError> {
    browser(session.send_value(method, params)).await
}
fn node_id(node: &Value) -> Result<i64, PageError> {
    node["backendNodeId"]
        .as_i64()
        .ok_or_else(|| bad("DOM node has no backend id"))
}
fn page_error(error: CoreError) -> PageError {
    match error {
        CoreError::UnknownPage(_)
        | CoreError::UnknownPageShort(_)
        | CoreError::Target(
            TargetError::PageTargetChanged(_)
            | TargetError::ProfileGone(_)
            | TargetError::DefaultProfileUnavailable(_)
            | TargetError::PinnedWindowClosed(_),
        )
        | CoreError::Cdp(
            CdpError::SessionGone
            | CdpError::NotConnected
            | CdpError::ConnectionLost
            | CdpError::ConnectionEpochChanged { .. },
        ) => PageError::Closed,
        CoreError::DocumentChanged => PageError::Navigated,
        CoreError::Cdp(CdpError::Timeout { .. }) => PageError::Timeout,
        CoreError::Cdp(CdpError::Protocol { code: -32800, .. }) => PageError::Cancelled,
        CoreError::Cdp(CdpError::Protocol { ref message, .. })
            if message.to_ascii_lowercase().contains("target closed")
                || message
                    .to_ascii_lowercase()
                    .contains("no target with given id") =>
        {
            PageError::Closed
        }
        CoreError::Cdp(CdpError::Protocol { ref message, .. })
            if message.to_ascii_lowercase().contains("timed out") =>
        {
            PageError::Timeout
        }
        CoreError::Cdp(CdpError::Protocol { ref message, .. })
            if message.to_ascii_lowercase().contains("cancelled")
                || message.to_ascii_lowercase().contains("canceled") =>
        {
            PageError::Cancelled
        }
        error => bad(&error.to_string()),
    }
}
fn bad(message: &str) -> PageError {
    PageError::Browser(message.to_owned())
}
fn text(value: &Value, key: &str) -> Result<String, PageError> {
    value[key]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| bad(&format!("Missing {key}")))
}
fn number(value: &Value, key: &str) -> Result<f64, PageError> {
    value[key]
        .as_f64()
        .filter(|value| value.is_finite())
        .ok_or_else(|| bad(&format!("Invalid {key}")))
}
fn valid_rect(rect: Rect) -> bool {
    [rect.x, rect.y, rect.width, rect.height]
        .into_iter()
        .all(f64::is_finite)
        && rect.width > 0.0
        && rect.height > 0.0
}
fn translate(rect: Rect, origin: Rect) -> Rect {
    Rect {
        x: rect.x + origin.x,
        y: rect.y + origin.y,
        ..rect
    }
}
fn quad_rect(quad: &Value) -> Result<Rect, PageError> {
    let points = quad
        .as_array()
        .filter(|points| points.len() == 8)
        .ok_or_else(|| bad("Invalid frame content quad"))?;
    let values = points
        .iter()
        .map(|v| {
            v.as_f64()
                .filter(|v| v.is_finite())
                .ok_or_else(|| bad("Invalid frame content quad"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let x = values
        .iter()
        .step_by(2)
        .copied()
        .fold(f64::INFINITY, f64::min);
    let y = values
        .iter()
        .skip(1)
        .step_by(2)
        .copied()
        .fold(f64::INFINITY, f64::min);
    Ok(Rect {
        x,
        y,
        width: values
            .iter()
            .step_by(2)
            .copied()
            .fold(f64::NEG_INFINITY, f64::max)
            - x,
        height: values
            .iter()
            .skip(1)
            .step_by(2)
            .copied()
            .fold(f64::NEG_INFINITY, f64::max)
            - y,
    })
}
fn collect_frame_parents(node: &Value, document: &str, parents: &mut HashMap<String, String>) {
    let owner = matches!(
        node["nodeName"].as_str(),
        Some("IFRAME" | "FRAME" | "OBJECT" | "EMBED" | "FENCEDFRAME")
    )
    .then(|| node["frameId"].as_str())
    .flatten();
    if let Some(id) = owner {
        parents.insert(id.to_owned(), document.to_owned());
    }
    for key in ["children", "shadowRoots"] {
        for child in node[key].as_array().into_iter().flatten() {
            collect_frame_parents(child, document, parents);
        }
    }
    if let Some(child) = node.get("contentDocument") {
        collect_frame_parents(child, owner.unwrap_or(document), parents);
    }
}

fn collect_owners(node: &Value, frames: &mut Vec<String>) {
    if matches!(
        node["nodeName"].as_str(),
        Some("IFRAME" | "FRAME" | "OBJECT" | "EMBED" | "FENCEDFRAME")
    ) && let Some(id) = node["frameId"].as_str()
    {
        frames.push(id.to_owned());
    }
    for key in ["children", "shadowRoots"] {
        for child in node[key].as_array().into_iter().flatten() {
            collect_owners(child, frames);
        }
    }
    if let Some(document) = node.get("contentDocument") {
        collect_owners(document, frames);
    }
}
fn find_frame<'a>(tree: &'a Value, id: &str) -> Option<&'a Value> {
    if tree["frame"]["id"] == id {
        return Some(&tree["frame"]);
    }
    tree["childFrames"]
        .as_array()?
        .iter()
        .find_map(|child| find_frame(child, id))
}
fn collect_shadow_roots<'a>(node: &'a Value, roots: &mut Vec<&'a Value>) {
    for root in node["shadowRoots"].as_array().into_iter().flatten() {
        roots.push(root);
        collect_shadow_roots(root, roots);
    }
    for child in node["children"].as_array().into_iter().flatten() {
        collect_shadow_roots(child, roots);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use browseros_cdp::{CdpError, CdpEvent, TargetedEvents};
    use browseros_core::{BrowserSession, CdpConnection, SessionId};
    use futures_util::future::BoxFuture;
    use serde_json::json;
    use std::{
        collections::VecDeque,
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
        },
    };
    use tokio::sync::{broadcast, mpsc};

    type TestResult = Result<(), Box<dyn std::error::Error>>;
    type Call = (String, Value, Option<SessionId>, tokio::time::Instant);
    struct Native {
        widget_url: &'static str,
        calls: Mutex<Vec<Call>>,
        evaluations: Mutex<VecDeque<Result<Value, CdpError>>>,
        session_evaluations: Mutex<HashMap<String, VecDeque<Result<Value, CdpError>>>>,
        function_results: Mutex<VecDeque<Result<Value, CdpError>>>,
        same_process: AtomicBool,
        child_failure: Mutex<Option<(&'static str, bool, CdpError)>>,
        session_failures: Mutex<HashMap<(String, String), (bool, CdpError)>>,
        session_delays: Mutex<HashMap<(String, String), Duration>>,
        child_urls: Mutex<HashMap<String, String>>,
        child_sessions_missing_frame: Mutex<HashSet<String>>,
        child_documents: Mutex<HashMap<String, Value>>,
        owners: Mutex<HashMap<String, i64>>,
        document: Mutex<Option<Value>>,
        top_document: Mutex<Option<Value>>,
        isolated_refused: AtomicBool,
        mark_failures: Mutex<Vec<i64>>,
        page_open: AtomicBool,
        events: broadcast::Sender<Arc<CdpEvent>>,
        targeted: TargetedEvents,
    }
    impl Native {
        fn new(widget_url: &'static str) -> Arc<Self> {
            Arc::new(Self {
                widget_url,
                calls: Mutex::new(Vec::new()),
                evaluations: Mutex::new(VecDeque::new()),
                session_evaluations: Mutex::new(HashMap::new()),
                function_results: Mutex::new(VecDeque::new()),
                same_process: AtomicBool::new(false),
                child_failure: Mutex::new(None),
                session_failures: Mutex::new(HashMap::new()),
                session_delays: Mutex::new(HashMap::new()),
                child_urls: Mutex::new(HashMap::new()),
                child_sessions_missing_frame: Mutex::new(HashSet::new()),
                child_documents: Mutex::new(HashMap::new()),
                owners: Mutex::new(HashMap::new()),
                document: Mutex::new(None),
                top_document: Mutex::new(None),
                isolated_refused: AtomicBool::new(false),
                mark_failures: Mutex::new(Vec::new()),
                page_open: AtomicBool::new(true),
                events: broadcast::channel(32).0,
                targeted: TargetedEvents::default(),
            })
        }
        fn reply(
            &self,
            method: &str,
            params: Value,
            session: Option<&SessionId>,
        ) -> Result<Value, CdpError> {
            self.calls.lock().map_err(|_| CdpError::SessionGone)?.push((
                method.into(),
                params.clone(),
                session.cloned(),
                tokio::time::Instant::now(),
            ));
            let session_str = session.map(SessionId::as_str);
            if let Some(sid) = session_str
                && let Some((close_page, error)) = self
                    .session_failures
                    .lock()
                    .map_err(|_| CdpError::SessionGone)?
                    .get(&(sid.to_owned(), method.to_owned()))
                    .cloned()
            {
                if close_page {
                    self.page_open.store(false, Ordering::SeqCst);
                }
                return Err(error);
            }
            let child_frame_id = session_str
                .and_then(|id| id.strip_prefix("s-"))
                .filter(|id| *id != "page");
            let child = child_frame_id.is_some();
            if child {
                let mut failure = self
                    .child_failure
                    .lock()
                    .map_err(|_| CdpError::SessionGone)?;
                if failure
                    .as_ref()
                    .is_some_and(|(expected, _, _)| *expected == method)
                    && let Some((_, close_page, error)) = failure.take()
                {
                    if close_page {
                        self.page_open.store(false, Ordering::SeqCst);
                    }
                    return Err(error);
                }
            }
            if method == "DOM.getDocument"
                && !child
                && let Some(document) = self
                    .top_document
                    .lock()
                    .map_err(|_| CdpError::SessionGone)?
                    .clone()
            {
                return Ok(json!({"root":document}));
            }
            if method == "DOM.describeNode"
                && params["depth"] == -1
                && !child
                && let Some(document) = self
                    .top_document
                    .lock()
                    .map_err(|_| CdpError::SessionGone)?
                    .clone()
                && let Some(node) = find_backend(&document, &params["backendNodeId"])
            {
                return Ok(json!({"node":node}));
            }
            if method == "Page.createIsolatedWorld" && self.isolated_refused.load(Ordering::SeqCst)
            {
                return Err(CdpError::Protocol {
                    code: -32000,
                    message: "No frame for given id found".into(),
                });
            }
            if method == "DOM.resolveNode"
                && self
                    .mark_failures
                    .lock()
                    .map_err(|_| CdpError::SessionGone)?
                    .contains(&params["backendNodeId"].as_i64().unwrap_or_default())
            {
                return Err(CdpError::Protocol {
                    code: -32000,
                    message: "No node with given id found".into(),
                });
            }
            if method == "DOM.getDocument"
                && let Some(frame_id) = child_frame_id
            {
                if let Some(document) = self
                    .child_documents
                    .lock()
                    .map_err(|_| CdpError::SessionGone)?
                    .get(frame_id)
                    .cloned()
                {
                    return Ok(json!({"root":document}));
                }
                if let Some(document) = self
                    .document
                    .lock()
                    .map_err(|_| CdpError::SessionGone)?
                    .clone()
                {
                    return Ok(json!({"root":document}));
                }
            }
            let tab = json!({"tabId":1,"targetId":"page","url":"http://fixture.test","title":"fixture","isActive":true,"isLoading":false,"loadProgress":1.0,"isPinned":false,"isHidden":false,"windowId":1});
            Ok(match method {
                "Browser.getTabs" => {
                    json!({"tabs":if self.page_open.load(Ordering::SeqCst) {vec![tab]} else {vec![]}})
                }
                "Browser.getTabInfo" => {
                    if !self.page_open.load(Ordering::SeqCst) {
                        return Err(CdpError::SessionGone);
                    }
                    json!({"tab":tab})
                }
                "Target.attachToTarget" => {
                    json!({"sessionId":format!("s-{}",params["targetId"].as_str().unwrap_or_default())})
                }
                "Page.getFrameTree" if child => {
                    let frame_id = child_frame_id.unwrap_or("widget");
                    let missing = self
                        .child_sessions_missing_frame
                        .lock()
                        .map_err(|_| CdpError::SessionGone)?
                        .contains(frame_id);
                    let reported_id = if missing { "other" } else { frame_id };
                    let url = self
                        .child_urls
                        .lock()
                        .map_err(|_| CdpError::SessionGone)?
                        .get(frame_id)
                        .cloned()
                        .unwrap_or_else(|| self.widget_url.to_owned());
                    json!({"frameTree":{"frame":{"id":reported_id,"parentId":"root","url":url,"loaderId":format!("{frame_id}-loader")}}})
                }
                "Page.getFrameTree" => {
                    let mut tree = json!({"frameTree":{"frame":{"id":"root","url":"http://fixture.test","loaderId":"main-loader"}}});
                    if self.same_process.load(Ordering::Relaxed) {
                        tree["frameTree"]["childFrames"] = json!([{"frame":{"id":"widget", "parentId":"root", "url":self.widget_url, "loaderId":"widget-loader"}}]);
                    }
                    tree
                }
                "DOM.getDocument" if child => {
                    json!({"root":{"nodeType":9,"backendNodeId":40,"children":[{"nodeName":"BODY","nodeType":1,"backendNodeId":41,"shadowRoots":[{"shadowRootType":"closed","nodeType":11,"backendNodeId":42,"children":[{"nodeName":"INPUT","nodeType":1,"backendNodeId":43}]}]}]}})
                }
                "DOM.getDocument" => {
                    let mut dom = json!({"root":{"nodeType":9,"backendNodeId":1,"children":[{"nodeName":"HTML","frameId":"root"},{"shadowRoots":[{"shadowRootType":"closed","children":[{"nodeName":"IFRAME","frameId":"widget","backendNodeId":5}]}]}]}});
                    if self.same_process.load(Ordering::Relaxed) {
                        dom["root"]["children"][1]["shadowRoots"][0]["children"][0]["contentDocument"] =
                            json!({"nodeType":9, "backendNodeId":70});
                    }
                    dom
                }
                "DOM.getFrameOwner" if params["frameId"] == "root" => {
                    return Err(CdpError::Protocol {
                        code: -32000,
                        message: "Frame with the given id does not belong to the target.".into(),
                    });
                }
                "DOM.getFrameOwner" => {
                    let owners = self.owners.lock().map_err(|_| CdpError::SessionGone)?;
                    let frame = params["frameId"].as_str().unwrap_or_default();
                    json!({"backendNodeId":owners.get(frame).copied().unwrap_or(5)})
                }
                "DOM.describeNode" if self.same_process.load(Ordering::Relaxed) => {
                    json!({"node":{"frameId":"widget", "contentDocument":{"nodeType":9, "backendNodeId":70}}})
                }
                "DOM.describeNode" => json!({"node":{"frameId":"widget"}}),
                "DOM.getBoxModel" => json!({"model":{"content":[30,40,330,40,330,105,30,105]}}),
                "Page.createIsolatedWorld" => json!({"executionContextId":77}),
                "Runtime.evaluate" => {
                    if let Some(sid) = session_str
                        && let Some(result) = self
                            .session_evaluations
                            .lock()
                            .map_err(|_| CdpError::SessionGone)?
                            .get_mut(sid)
                            .and_then(VecDeque::pop_front)
                    {
                        return result;
                    }
                    if let Some(result) = self
                        .evaluations
                        .lock()
                        .map_err(|_| CdpError::SessionGone)?
                        .pop_front()
                    {
                        return result;
                    }
                    let expression = params["expression"].as_str().unwrap_or_default();
                    json!({"result":{"value":if expression.contains("scrollX") {json!({"x":125,"y":300})} else if expression.contains("innerWidth") {json!({"width":800,"height":600})} else if params["contextId"] == 77 {json!("https://widget.test")} else {json!("main")}}})
                }
                "DOM.resolveNode" => {
                    json!({"object":{"objectId":format!("node-{}",params["backendNodeId"])}})
                }
                "Runtime.callFunctionOn" => {
                    if let Some(result) = self
                        .function_results
                        .lock()
                        .map_err(|_| CdpError::SessionGone)?
                        .pop_front()
                    {
                        return result;
                    }
                    if params["functionDeclaration"]
                        .as_str()
                        .is_some_and(|s| s.contains("__browserosCaptchaRoots"))
                    {
                        return Ok(json!({"result":{"value":true}}));
                    }
                    json!({"result":{"value":if params["objectId"] == "node-42" && params["arguments"][0]["value"] == "input[type=checkbox]" {json!({"x":9,"y":20,"width":24,"height":24})} else {Value::Null}}})
                }
                "Page.captureScreenshot" => json!({"data":"iVBORw0KGgo="}),
                "Network.getCookies" => json!({"cookies":[
                    {"name":"session","value":"fixture-session"},
                    {"name":"cf_clearance","value":"fixture-clearance"}
                ]}),
                "Page.enable"
                | "DOM.enable"
                | "Runtime.enable"
                | "Accessibility.enable"
                | "Target.setAutoAttach"
                | "Runtime.releaseObject"
                | "Input.dispatchMouseEvent" => json!({}),
                _ => {
                    return Err(CdpError::Protocol {
                        code: -1,
                        message: format!("unexpected {method}"),
                    });
                }
            })
        }
        fn calls(&self, method: &str) -> Result<Vec<Call>, String> {
            Ok(self
                .calls
                .lock()
                .map_err(|_| "poisoned")?
                .iter()
                .filter(|call| call.0 == method)
                .cloned()
                .collect())
        }
    }
    impl CdpConnection for Native {
        fn send<'a>(
            &'a self,
            method: &'a str,
            params: Value,
            session: Option<&'a SessionId>,
        ) -> BoxFuture<'a, Result<Value, CdpError>> {
            Box::pin(async move {
                let delay = session.and_then(|sid| {
                    self.session_delays.lock().ok().and_then(|delays| {
                        delays
                            .get(&(sid.as_str().to_owned(), method.to_owned()))
                            .copied()
                    })
                });
                if let Some(delay) = delay {
                    tokio::time::sleep(delay).await;
                }
                self.reply(method, params, session)
            })
        }
        fn send_raw_json<'a>(
            &'a self,
            method: &'a str,
            params: &'a str,
            session: Option<&'a SessionId>,
        ) -> BoxFuture<'a, Result<String, CdpError>> {
            Box::pin(async move {
                Ok(serde_json::to_string(&self.reply(
                    method,
                    serde_json::from_str(params)?,
                    session,
                )?)?)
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
    fn fixture() -> (Arc<Native>, LivePage) {
        let native = Native::new("https://widget.test");
        let view = BrowserView::unbound(
            BrowserSession::new(native.clone(), Default::default()),
            None,
        );
        (
            native,
            LivePage::with_dom_world(view, PageId(1), DomWorld::Isolated),
        )
    }
    fn widget() -> FrameRef {
        FrameRef {
            frame_id: "widget".into(),
            url: "https://widget.test".into(),
            rect: Some(Rect {
                x: 30.0,
                y: 40.0,
                width: 300.0,
                height: 65.0,
            }),
        }
    }

    const DOM_PROBE: &str = "function(closedRoots, truncated) { /* dom-probe */ }";

    #[tokio::test]
    async fn cookie_names_only_reads_the_requested_url() -> TestResult {
        let (native, page) = fixture();
        let url = "http://fixture.test/checkout";
        assert_eq!(page.cookie_names(url).await?, ["session", "cf_clearance"]);
        let calls = native.calls("Network.getCookies")?;
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].1, json!({"urls":[url]}));
        Ok(())
    }

    fn scanned(native: &Native, value: Value) -> Result<(), String> {
        native
            .evaluations
            .lock()
            .map_err(|_| "poisoned")?
            .push_back(Ok(json!({"result":{"value":value}})));
        Ok(())
    }

    fn scan_expression(native: &Native) -> Result<String, String> {
        native
            .calls("Runtime.evaluate")?
            .into_iter()
            .filter_map(|call| call.1["expression"].as_str().map(str::to_owned))
            .find(|expression| expression.contains("dom-probe"))
            .ok_or_else(|| "no DOM scan was evaluated".to_owned())
    }

    fn marked(native: &Native) -> Result<Vec<Value>, String> {
        Ok(native
            .calls("DOM.resolveNode")?
            .into_iter()
            .map(|call| call.1["backendNodeId"].clone())
            .collect())
    }

    #[tokio::test]
    async fn tests_that_only_closed_roots_in_the_frame_document_are_marked() -> TestResult {
        let (native, page) = fixture();
        *native.document.lock().map_err(|_| "poisoned")? = Some(json!({
            "nodeType":9,"backendNodeId":40,"children":[{
                "shadowRoots":[
                    {"shadowRootType":"closed","backendNodeId":42},
                    {"shadowRootType":"open","backendNodeId":43,"children":[{
                        "shadowRoots":[{"shadowRootType":"closed","backendNodeId":44}]
                    }]},
                    {"shadowRootType":"user-agent","backendNodeId":45}
                ]
            },{
                "nodeName":"IFRAME","frameId":"nested","contentDocument":{
                    "shadowRoots":[{"shadowRootType":"closed","backendNodeId":99}]
                }
            }]
        }));
        scanned(&native, json!({"widgets":[]}))?;
        let result = page.scan_dom(Some(&widget()), DOM_PROBE).await?;
        assert_eq!(result, json!({"widgets":[]}));
        assert_eq!(marked(&native)?, [json!(42), json!(44)]);
        for call in native.calls("DOM.resolveNode")? {
            assert_eq!(call.1["executionContextId"], 77);
            assert_eq!(call.2.as_ref().map(SessionId::as_str), Some("s-widget"));
        }
        let expression = scan_expression(&native)?;
        assert!(expression.contains("roots.length !== 2"));
        assert!(expression.contains("(roots, false)"));
        let evaluate = native.calls("Runtime.evaluate")?;
        assert!(evaluate.iter().all(|call| call.1["contextId"] == 77));
        assert_eq!(native.calls("Runtime.releaseObject")?.len(), 2);
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_closed_root_marks_stop_at_64_and_report_truncation() -> TestResult {
        for count in [64, 65] {
            let (native, page) = fixture();
            let roots: Vec<_> = (0..count)
                .map(|id| json!({"shadowRootType":"closed","backendNodeId":id}))
                .collect();
            *native.document.lock().map_err(|_| "poisoned")? = Some(json!({"shadowRoots":roots}));
            scanned(&native, json!({}))?;
            page.scan_dom(Some(&widget()), DOM_PROBE).await?;
            assert_eq!(native.calls("DOM.resolveNode")?.len(), 64);
            let expression = scan_expression(&native)?;
            assert!(expression.contains("roots.length !== 64"));
            assert!(expression.contains(&format!("(roots, {})", count > 64)));
        }
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_an_unmarkable_closed_root_is_skipped_as_truncated() -> TestResult {
        let (native, page) = fixture();
        *native.document.lock().map_err(|_| "poisoned")? = Some(json!({"shadowRoots":[
            {"shadowRootType":"closed","backendNodeId":42},
            {"shadowRootType":"closed","backendNodeId":43}
        ]}));
        native
            .mark_failures
            .lock()
            .map_err(|_| "poisoned")?
            .push(42);
        scanned(&native, json!({"widgets":[]}))?;
        assert_eq!(
            page.scan_dom(Some(&widget()), DOM_PROBE).await?,
            json!({"widgets":[]})
        );
        let expression = scan_expression(&native)?;
        assert!(expression.contains("roots.length !== 1"));
        assert!(expression.contains("(roots, true)"));
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_closed_root_transport_errors_are_typed() -> TestResult {
        for (error, close_page, expected) in [
            (CdpError::SessionGone, true, PageError::Closed),
            (
                CdpError::Protocol {
                    code: -32800,
                    message: "cancelled".into(),
                },
                false,
                PageError::Cancelled,
            ),
        ] {
            let (native, page) = fixture();
            *native.document.lock().map_err(|_| "poisoned")? =
                Some(json!({"shadowRoots":[{"shadowRootType":"closed","backendNodeId":42}]}));
            *native.child_failure.lock().map_err(|_| "poisoned")? =
                Some(("DOM.resolveNode", close_page, error));
            assert_eq!(
                page.scan_dom(Some(&widget()), DOM_PROBE).await,
                Err(expected)
            );
            assert!(scan_expression(&native).is_err());
        }
        let (native, page) = fixture();
        native
            .evaluations
            .lock()
            .map_err(|_| "poisoned")?
            .push_back(Err(CdpError::Timeout {
                method: "Runtime.evaluate".into(),
            }));
        assert_eq!(
            page.scan_dom(Some(&widget()), DOM_PROBE).await,
            Err(PageError::Timeout)
        );
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_a_replaced_document_fails_the_scan() -> TestResult {
        let (native, page) = fixture();
        scanned(&native, json!({"stale":true}))?;
        assert!(matches!(
            page.scan_dom(Some(&widget()), DOM_PROBE).await,
            Err(PageError::Browser(_))
        ));
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_a_refused_isolated_world_never_falls_back_to_the_page() -> TestResult {
        let (native, page) = fixture();
        *native.document.lock().map_err(|_| "poisoned")? =
            Some(json!({"shadowRoots":[{"shadowRootType":"closed","backendNodeId":42}]}));
        native.isolated_refused.store(true, Ordering::SeqCst);
        assert!(page.scan_dom(Some(&widget()), DOM_PROBE).await.is_err());
        assert!(page.scan_dom(None, DOM_PROBE).await.is_err());
        assert!(
            !native.calls("Page.createIsolatedWorld")?.is_empty(),
            "the scan asked for an isolated world before it gave up"
        );
        assert!(
            native
                .calls("DOM.resolveNode")?
                .iter()
                .all(|call| call.1.get("executionContextId").is_some()),
            "a context-less resolveNode would run in the page world"
        );
        assert!(scan_expression(&native).is_err());
        assert!(native.calls("Runtime.callFunctionOn")?.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_the_page_world_policy_never_creates_an_isolated_world() -> TestResult {
        let native = Native::new("https://widget.test");
        let view = BrowserView::unbound(
            BrowserSession::new(native.clone(), Default::default()),
            None,
        );
        let page = LivePage::with_dom_world(view, PageId(1), DomWorld::Page);
        *native.document.lock().map_err(|_| "poisoned")? =
            Some(json!({"shadowRoots":[{"shadowRootType":"closed","backendNodeId":42}]}));
        scanned(&native, json!({"widgets":[]}))?;
        assert_eq!(
            page.scan_dom(Some(&widget()), DOM_PROBE).await?,
            json!({"widgets":[]})
        );
        assert!(native.calls("Page.createIsolatedWorld")?.is_empty());
        assert_eq!(marked(&native)?, [json!(42)]);
        assert!(
            native
                .calls("DOM.resolveNode")?
                .iter()
                .all(|call| call.1.get("executionContextId").is_none())
        );
        scan_expression(&native)?;
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_a_same_process_child_is_scanned_on_its_parent_session() -> TestResult {
        let (native, page) = fixture();
        native.same_process.store(true, Ordering::Relaxed);
        *native.top_document.lock().map_err(|_| "poisoned")? = Some(json!({
            "nodeType":9,"backendNodeId":1,"children":[
                {"shadowRoots":[{"shadowRootType":"closed","backendNodeId":60}]},
                {"nodeName":"IFRAME","frameId":"widget","backendNodeId":5,"contentDocument":{
                    "nodeType":9,"backendNodeId":70,"children":[{
                        "shadowRoots":[{"shadowRootType":"closed","backendNodeId":71}]
                    }]
                }}
            ]
        }));
        page.scan_frames(None).await?;
        scanned(&native, json!({"widgets":[]}))?;
        let page_reads = native.calls("DOM.getDocument")?.len();
        page.scan_dom(Some(&widget()), DOM_PROBE).await?;
        assert_eq!(marked(&native)?, [json!(71)]);
        // The frame's own subtree, not the whole page again.
        assert_eq!(native.calls("DOM.getDocument")?.len(), page_reads);
        let worlds = native.calls("Page.createIsolatedWorld")?;
        assert!(!worlds.is_empty());
        for call in worlds {
            assert_eq!(call.1["frameId"], "widget");
            assert_eq!(call.2.as_ref().map(SessionId::as_str), Some("s-page"));
        }
        for call in native.calls("DOM.resolveNode")? {
            assert_eq!(call.2.as_ref().map(SessionId::as_str), Some("s-page"));
        }
        let expression = scan_expression(&native)?;
        assert!(expression.contains("roots.length !== 1"));
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_live_recaptcha_solves_on_a_small_stack() -> anyhow::Result<()> {
        use super::super::{
            LiveDriver, SolveCtx, SolveDriver,
            config::CaptchaConfig,
            events::{CaptchaEventBus, EventLog},
            providers::ProviderChain,
            reservation::TabReservations,
            types::{CaptchaKind, Challenge, ChallengeState, SolveMethod, SolveStatus},
        };
        use tokio_util::sync::CancellationToken;

        let native = Native::new("https://www.google.com/recaptcha/api2/anchor?k=test-key");
        for checked in [false, true] {
            for value in [
                json!({"width":800,"height":600}),
                json!({"tokens": if checked { &["fresh-token"][..] } else { &[] }, "present": true, "hidden": false, "frameReady": false}),
                json!({"checked":checked,"error":false,"rect":{"x":9,"y":20,"width":24,"height":24}}),
            ] {
                native
                    .evaluations
                    .lock()
                    .map_err(|_| anyhow::anyhow!("poisoned"))?
                    .push_back(Ok(json!({"result":{"value":value}})));
            }
        }
        let page = LivePage::new(
            BrowserView::unbound(
                BrowserSession::new(native.clone(), Default::default()),
                None,
            ),
            PageId(1),
        );
        let backend = ProviderChain::new(&CaptchaConfig::default());
        let events = EventLog::new(CaptchaEventBus::new(), "small-stack".into(), 1);
        let reservations = Arc::<TabReservations>::default();
        let lease = reservations
            .try_reserve(1, "small-stack")
            .map_err(|_| anyhow::anyhow!("page busy"))?;
        let cancel = CancellationToken::new();
        let ctx = SolveCtx {
            page: &page,
            backend: &backend,
            payments: &Default::default(),
            events: &events,
            lease: &lease,
            cancel: &cancel,
            deadline: tokio::time::Instant::now() + Duration::from_secs(10),
            page_url: "http://fixture.test".into(),
            document: DocumentId {
                url: "http://fixture.test".into(),
                loader_id: "main-loader".into(),
            },
            user_agent: None,
            forced_method: None,
        };
        let challenge = Challenge {
            kind: CaptchaKind::RecaptchaV2,
            state: ChallengeState::Active,
            frame: None,
            challenge_frame: None,
            host_frame: None,
            sitekey: Some("test-key".into()),
            invisible: false,
            enterprise: false,
            recaptcha_s: None,
            action: None,
            cdata: None,
            callback: None,
        };
        let result = std::thread::scope(|scope| -> anyhow::Result<_> {
            std::thread::Builder::new()
                .name("captcha-small-stack".into())
                .stack_size(512 * 1024)
                .spawn_scoped(scope, || -> anyhow::Result<_> {
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()?;
                    Ok(runtime.block_on(LiveDriver.solve(&ctx, &challenge)))
                })?
                .join()
                .map_err(|_| anyhow::anyhow!("solver thread panicked"))?
        })?;
        assert_eq!(result.status, SolveStatus::Solved);
        assert_eq!(result.method, SolveMethod::Checkbox);
        assert_eq!(result.attempts.checkbox, 1);
        assert_eq!(result.paid_tasks, 0);
        assert_eq!(
            native
                .calls("Input.dispatchMouseEvent")
                .map_err(anyhow::Error::msg)?
                .len(),
            6
        );
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_frame_main_evaluation_uses_the_document_world_in_both_sessions()
    -> TestResult {
        for (same_process, session, object) in
            [(false, "s-widget", "node-40"), (true, "s-page", "node-70")]
        {
            let (native, page) = fixture();
            native.same_process.store(same_process, Ordering::Relaxed);
            native
                .function_results
                .lock()
                .map_err(|_| "poisoned")?
                .push_back(Ok(json!({"result":{"value":"page-global"}})));
            assert_eq!(
                page.eval_in_frame_main(&widget(), "window.widgetCallback()")
                    .await?,
                json!("page-global")
            );
            assert!(native.calls("Page.createIsolatedWorld")?.is_empty());
            assert!(native.calls("Runtime.evaluate")?.is_empty());
            let calls = native.calls("Runtime.callFunctionOn")?;
            assert_eq!(calls.len(), 1);
            assert_eq!(calls[0].2.as_ref().map(SessionId::as_str), Some(session));
            assert_eq!(calls[0].1["objectId"], object);
            assert_eq!(
                calls[0].1["functionDeclaration"],
                "function() { return (window.widgetCallback()); }"
            );
            assert_eq!(calls[0].1["returnByValue"], true);
            assert_eq!(calls[0].1["awaitPromise"], true);
            let resolves = native.calls("DOM.resolveNode")?;
            assert!(
                resolves
                    .iter()
                    .all(|call| call.1.get("executionContextId").is_none())
            );
            let released = native.calls("Runtime.releaseObject")?;
            assert_eq!(released.len(), 1);
            assert_eq!(released[0].1["objectId"], object);
        }
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_frame_main_exceptions_are_browser_errors_and_release_the_document()
    -> TestResult {
        let (native, page) = fixture();
        native.function_results.lock().map_err(|_| "poisoned")?.push_back(Ok(json!({"exceptionDetails":{"text":"Uncaught", "exception":{"description":"Error: callback failed"}}})));
        assert_eq!(
            page.eval_in_frame_main(&widget(), "window.widgetCallback()")
                .await,
            Err(PageError::Browser("Error: callback failed".into()))
        );
        assert_eq!(native.calls("Runtime.releaseObject")?.len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_main_and_child_evaluation_run_in_their_own_sessions() -> TestResult {
        let (native, page) = fixture();
        assert_eq!(page.eval_main("location.href").await?, json!("main"));
        assert_eq!(
            page.eval_in_frame(&widget(), "location.href").await?,
            json!("main")
        );
        // Which world `eval_in_frame` uses follows the isolated-world switch, which tests leave
        // off; `PageJs` owns and tests that choice.
        let calls = native.calls("Runtime.evaluate")?;
        assert!(calls[0].1.get("contextId").is_none());
        assert_eq!(calls[0].2.as_ref().map(SessionId::as_str), Some("s-page"));
        assert_eq!(calls[1].2.as_ref().map(SessionId::as_str), Some("s-widget"));
        assert_eq!(calls[0].1["awaitPromise"], true);
        assert_eq!(calls[0].1["returnByValue"], true);
        assert_eq!(calls[0].1["timeout"], 2000);
        Ok(())
    }
    #[tokio::test]
    async fn tests_that_exceptions_and_transport_failures_are_typed() -> TestResult {
        let (native, page) = fixture();
        let cases = [
            (
                Ok(
                    json!({"exceptionDetails":{"text":"Uncaught","exception":{"description":"Error: broken"}}}),
                ),
                PageError::Browser("Error: broken".into()),
            ),
            (Err(CdpError::SessionGone), PageError::Closed),
            (
                Err(CdpError::Timeout {
                    method: "Runtime.evaluate".into(),
                }),
                PageError::Timeout,
            ),
            (
                Err(CdpError::Protocol {
                    code: -32800,
                    message: "cancelled".into(),
                }),
                PageError::Cancelled,
            ),
            (
                Err(CdpError::Protocol {
                    code: -32000,
                    message: "Target closed".into(),
                }),
                PageError::Closed,
            ),
            (
                Err(CdpError::Protocol {
                    code: -32000,
                    message: "Request timed out".into(),
                }),
                PageError::Timeout,
            ),
            (
                Err(CdpError::Protocol {
                    code: -32000,
                    message: "other".into(),
                }),
                PageError::Browser("CDP error: other".into()),
            ),
        ];
        for (response, expected) in cases {
            native
                .evaluations
                .lock()
                .map_err(|_| "poisoned")?
                .push_back(response);
            assert_eq!(page.eval_main("1").await, Err(expected));
        }
        Ok(())
    }
    #[tokio::test]
    async fn tests_that_removed_frames_are_browser_errors_while_the_page_remains_open() -> TestResult
    {
        let (_, page) = fixture();
        let mut frame = widget();
        frame.frame_id = "removed".into();
        assert!(matches!(
            page.eval_in_frame(&frame, "1").await,
            Err(PageError::Browser(_))
        ));
        assert!(matches!(
            page.query_rect_in_frame(&frame, "input").await,
            Err(PageError::Browser(_))
        ));
        assert!(page.document().await.is_ok());
        Ok(())
    }
    #[tokio::test]
    async fn tests_that_detached_children_are_distinguished_from_closed_pages() -> TestResult {
        for method in [
            "Page.getFrameTree",
            "Runtime.evaluate",
            "DOM.getDocument",
            "Runtime.callFunctionOn",
        ] {
            for close_page in [false, true] {
                let (native, page) = fixture();
                *native.child_failure.lock().map_err(|_| "poisoned")? =
                    Some((method, close_page, CdpError::SessionGone));
                let result = match method {
                    "Page.getFrameTree" | "DOM.getDocument" | "Runtime.callFunctionOn" => page
                        .query_rect_in_frame(&widget(), "input[type=checkbox]")
                        .await
                        .map(|_| ()),
                    _ => page.eval_in_frame(&widget(), "1").await.map(|_| ()),
                };
                if close_page {
                    assert_eq!(result, Err(PageError::Closed), "{method}");
                } else {
                    assert!(
                        matches!(result, Err(PageError::Browser(_))),
                        "{method}: {result:?}"
                    );
                    assert!(page.document().await.is_ok());
                }
            }
        }
        // Frame enumeration isolates a detached child when the page stays open, and still aborts
        // with `PageError::Closed` when the page itself closed.
        for close_page in [false, true] {
            let (native, page) = fixture();
            *native.child_failure.lock().map_err(|_| "poisoned")? =
                Some(("Page.getFrameTree", close_page, CdpError::SessionGone));
            let result = page.scan_frames(None).await;
            if close_page {
                assert_eq!(result, Err(PageError::Closed));
            } else {
                let list = result?;
                assert!(!list.complete);
                assert_eq!(list.frames.len(), 1);
                assert_eq!(list.frames[0].frame_id, "root");
                assert!(page.document().await.is_ok());
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_failing_child_iframe_is_isolated_while_sibling_is_returned() -> TestResult {
        let recaptcha_url = "https://www.google.com/recaptcha/api2/anchor?k=instacart-key";
        enum FailureCase {
            Protocol,
            Detached,
            MissingFromTree,
            Timeout,
            ChildDomProtocol,
        }
        for case in [
            FailureCase::Protocol,
            FailureCase::Detached,
            FailureCase::MissingFromTree,
            FailureCase::Timeout,
            FailureCase::ChildDomProtocol,
        ] {
            let (native, page) = fixture();
            *native.top_document.lock().map_err(|_| "poisoned")? = Some(json!({
                "nodeType": 9,
                "backendNodeId": 1,
                "children": [
                    {"nodeName": "IFRAME", "frameId": "broken-ad", "backendNodeId": 5},
                    {"nodeName": "IFRAME", "frameId": "recaptcha", "backendNodeId": 6}
                ]
            }));
            native
                .child_urls
                .lock()
                .map_err(|_| "poisoned")?
                .insert("broken-ad".into(), "https://ads.example.test/slot".into());
            native
                .child_urls
                .lock()
                .map_err(|_| "poisoned")?
                .insert("recaptcha".into(), recaptcha_url.into());
            match case {
                FailureCase::Protocol => {
                    native
                        .session_failures
                        .lock()
                        .map_err(|_| "poisoned")?
                        .insert(
                            ("s-broken-ad".into(), "Page.getFrameTree".into()),
                            (
                                false,
                                CdpError::Protocol {
                                    code: -32000,
                                    message: "Target crashed".into(),
                                },
                            ),
                        );
                }
                FailureCase::Detached => {
                    native
                        .session_failures
                        .lock()
                        .map_err(|_| "poisoned")?
                        .insert(
                            ("s-broken-ad".into(), "Page.getFrameTree".into()),
                            (false, CdpError::SessionGone),
                        );
                }
                FailureCase::MissingFromTree => {
                    native
                        .child_sessions_missing_frame
                        .lock()
                        .map_err(|_| "poisoned")?
                        .insert("broken-ad".into());
                }
                FailureCase::Timeout => {
                    native
                        .session_failures
                        .lock()
                        .map_err(|_| "poisoned")?
                        .insert(
                            ("s-broken-ad".into(), "Page.getFrameTree".into()),
                            (
                                false,
                                CdpError::Timeout {
                                    method: "Page.getFrameTree".into(),
                                },
                            ),
                        );
                }
                FailureCase::ChildDomProtocol => {
                    native
                        .session_failures
                        .lock()
                        .map_err(|_| "poisoned")?
                        .insert(
                            ("s-broken-ad".into(), "DOM.getDocument".into()),
                            (
                                false,
                                CdpError::Protocol {
                                    code: -32000,
                                    message: "Document unavailable".into(),
                                },
                            ),
                        );
                }
            }

            let list = page.scan_frames(None).await?;
            assert!(!list.complete);
            assert_eq!(list.frames[0].frame_id, "root");
            let recaptcha = list
                .frames
                .iter()
                .find(|f| f.frame_id == "recaptcha")
                .ok_or("sibling recaptcha frame was dropped")?;
            assert_eq!(recaptcha.url, recaptcha_url);
            assert!(recaptcha.rect.is_some());
            if matches!(case, FailureCase::ChildDomProtocol) {
                assert!(list.frames.iter().any(|f| f.frame_id == "broken-ad"));
            } else {
                assert!(!list.frames.iter().any(|f| f.frame_id == "broken-ad"));
            }

            // `frames()` callers (recaptcha / turnstile flows) also receive readable frames.
            let frames = page.frames().await?;
            assert!(frames.iter().any(|f| f.frame_id == "recaptcha"));
        }
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_hung_child_iframe_does_not_starve_sibling_or_nested_frames() -> TestResult {
        let (native, page) = fixture();
        let direct_url = "https://www.google.com/recaptcha/api2/anchor?k=direct-key";
        let nested_url = "https://www.google.com/recaptcha/api2/anchor?k=nested-key";
        *native.top_document.lock().map_err(|_| "poisoned")? = Some(json!({
            "nodeType": 9,
            "backendNodeId": 1,
            "children": [
                {"nodeName": "IFRAME", "frameId": "hung-ad", "backendNodeId": 5},
                {"nodeName": "IFRAME", "frameId": "hung-dom-ad", "backendNodeId": 6},
                {"nodeName": "IFRAME", "frameId": "wrapper", "backendNodeId": 7},
                {"nodeName": "IFRAME", "frameId": "direct-recaptcha", "backendNodeId": 8}
            ]
        }));
        {
            let mut urls = native.child_urls.lock().map_err(|_| "poisoned")?;
            urls.insert("hung-ad".into(), "https://ads.example.test/hung".into());
            urls.insert(
                "hung-dom-ad".into(),
                "https://ads.example.test/hung-dom".into(),
            );
            urls.insert(
                "wrapper".into(),
                "https://checkout.example.test/frame".into(),
            );
            urls.insert("direct-recaptcha".into(), direct_url.into());
            urls.insert("nested-recaptcha".into(), nested_url.into());
        }
        native
            .child_documents
            .lock()
            .map_err(|_| "poisoned")?
            .insert(
                "wrapper".into(),
                json!({
                    "nodeType": 9,
                    "backendNodeId": 40,
                    "children": [
                        {"nodeName": "IFRAME", "frameId": "nested-recaptcha", "backendNodeId": 45}
                    ]
                }),
            );
        {
            let mut delays = native.session_delays.lock().map_err(|_| "poisoned")?;
            delays.insert(
                ("s-hung-ad".into(), "Page.getFrameTree".into()),
                Duration::from_secs(10),
            );
            delays.insert(
                ("s-hung-dom-ad".into(), "DOM.getDocument".into()),
                Duration::from_secs(10),
            );
        }

        let started = Instant::now();
        let list = page.scan_frames(Some(Duration::from_millis(900))).await?;
        let elapsed = started.elapsed();

        assert!(!list.complete);
        assert!(elapsed <= CHILD_FRAME_TIMEOUT + Duration::from_millis(50));
        let ids: Vec<&str> = list.frames.iter().map(|f| f.frame_id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "root",
                "hung-dom-ad",
                "wrapper",
                "direct-recaptcha",
                "nested-recaptcha"
            ]
        );
        assert_eq!(list.frames[3].url, direct_url);
        assert_eq!(list.frames[4].url, nested_url);
        assert_eq!(
            page.frame_parent_ids()
                .await?
                .get("nested-recaptcha")
                .map(String::as_str),
            Some("wrapper")
        );
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_fatal_child_errors_abort_frame_enumeration_immediately() -> TestResult {
        assert!(is_fatal_child_error(&PageError::Closed));
        assert!(is_fatal_child_error(&PageError::Navigated));
        assert!(is_fatal_child_error(&PageError::Cancelled));
        assert!(!is_fatal_child_error(&PageError::Timeout));
        assert!(!is_fatal_child_error(&PageError::Browser("boom".into())));

        for (close_page, cdp_error, expected) in [
            (true, CdpError::SessionGone, PageError::Closed),
            (
                false,
                CdpError::Protocol {
                    code: -32800,
                    message: "cancelled".into(),
                },
                PageError::Cancelled,
            ),
        ] {
            let (native, page) = fixture();
            *native.top_document.lock().map_err(|_| "poisoned")? = Some(json!({
                "nodeType": 9,
                "backendNodeId": 1,
                "children": [
                    {"nodeName": "IFRAME", "frameId": "hung-ad", "backendNodeId": 5},
                    {"nodeName": "IFRAME", "frameId": "fatal-child", "backendNodeId": 6}
                ]
            }));
            native
                .session_delays
                .lock()
                .map_err(|_| "poisoned")?
                .insert(
                    ("s-hung-ad".into(), "Page.getFrameTree".into()),
                    Duration::from_secs(10),
                );
            native
                .session_failures
                .lock()
                .map_err(|_| "poisoned")?
                .insert(
                    ("s-fatal-child".into(), "Page.getFrameTree".into()),
                    (close_page, cdp_error),
                );

            let started = Instant::now();
            let result = page.scan_frames(None).await;
            assert_eq!(result, Err(expected));
            assert!(
                started.elapsed() < CHILD_FRAME_TIMEOUT,
                "fatal error waited for hung sibling ({:?})",
                started.elapsed()
            );
        }
        Ok(())
    }

    fn find_backend(node: &Value, id: &Value) -> Option<Value> {
        if node["backendNodeId"] == *id {
            return Some(node.clone());
        }
        ["children", "shadowRoots"]
            .iter()
            .flat_map(|key| node[*key].as_array().into_iter().flatten())
            .chain(node.get("contentDocument"))
            .find_map(|child| find_backend(child, id))
    }

    #[tokio::test]
    async fn tests_that_a_frame_list_reads_the_page_once_however_many_frames() -> TestResult {
        let (native, page) = fixture();
        let ids = ["ad-1", "ad-2", "ad-3", "ad-4", "ad-5", "wrapper"];
        let children: Vec<Value> = ids
            .iter()
            .zip(5..)
            .map(|(id, backend)| json!({"nodeName":"IFRAME","frameId":id,"backendNodeId":backend}))
            .collect();
        *native.top_document.lock().map_err(|_| "poisoned")? =
            Some(json!({"nodeType":9,"backendNodeId":1,"children":children}));
        for id in ids {
            native
                .child_urls
                .lock()
                .map_err(|_| "poisoned")?
                .insert(id.into(), format!("https://{id}.example.test/"));
        }
        native.child_urls.lock().map_err(|_| "poisoned")?.insert(
            "recaptcha".into(),
            "https://www.google.com/recaptcha/api2/anchor".into(),
        );
        native
            .child_documents
            .lock()
            .map_err(|_| "poisoned")?
            .insert(
                "wrapper".into(),
                json!({"nodeType":9,"backendNodeId":40,"children":[
                    {"nodeName":"IFRAME","frameId":"recaptcha","backendNodeId":45}
                ]}),
            );
        let list = page.scan_frames(None).await?;
        assert!(list.complete);
        assert_eq!(list.frames.len(), 2 + ids.len());
        let reads = |session: &str| -> Result<usize, Box<dyn std::error::Error>> {
            Ok(native
                .calls("DOM.getDocument")?
                .into_iter()
                .filter(|call| call.2.as_ref().map(SessionId::as_str) == Some(session))
                .count())
        };
        // Each document is read once by the scan itself, not again for each frame in it.
        assert_eq!(reads("s-page")?, 1);
        assert_eq!(reads("s-wrapper")?, 1);
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_a_frame_replaced_after_the_list_is_looked_up_again() -> TestResult {
        let (native, page) = fixture();
        *native.top_document.lock().map_err(|_| "poisoned")? = Some(json!({
            "nodeType":9,"backendNodeId":1,
            "children":[{"nodeName":"IFRAME","frameId":"ad","backendNodeId":5}]
        }));
        let list = page.scan_frames(None).await?;
        let ad = list
            .frames
            .iter()
            .find(|frame| frame.frame_id == "ad")
            .ok_or("ad frame not listed")?
            .clone();
        // The ad's iframe element is replaced: the session the list resolved is refused.
        *native.top_document.lock().map_err(|_| "poisoned")? = Some(json!({
            "nodeType":9,"backendNodeId":1,
            "children":[{"nodeName":"IFRAME","frameId":"ad","backendNodeId":6}]
        }));
        native
            .owners
            .lock()
            .map_err(|_| "poisoned")?
            .insert("ad".into(), 6);
        scanned(&native, json!({"widgets":[]}))?;
        assert_eq!(
            page.scan_dom(Some(&ad), DOM_PROBE).await?,
            json!({"widgets":[]})
        );
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_a_frame_moved_out_of_process_after_the_list_scans() -> TestResult {
        let (native, page) = fixture();
        native.same_process.store(true, Ordering::SeqCst);
        let list = page.scan_frames(None).await?;
        let widget = list
            .frames
            .iter()
            .find(|frame| frame.frame_id == "widget")
            .ok_or("widget not listed")?
            .clone();
        // A cross-site navigation moves the frame out of its parent's process.
        native.same_process.store(false, Ordering::SeqCst);
        scanned(&native, json!({"widgets":[]}))?;
        assert_eq!(
            page.scan_dom(Some(&widget), DOM_PROBE).await?,
            json!({"widgets":[]})
        );
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_solve_steps_after_the_list_read_only_their_frame() -> TestResult {
        let (native, page) = fixture();
        native.same_process.store(true, Ordering::SeqCst);
        let list = page.scan_frames(None).await?;
        let widget = list
            .frames
            .iter()
            .find(|frame| frame.frame_id == "widget")
            .ok_or("widget not listed")?
            .clone();
        let page_reads = native.calls("DOM.getDocument")?.len();
        let _ = page.eval_in_frame(&widget, "1").await;
        let _ = page.eval_in_frame_main(&widget, "1").await;
        let _ = page.query_rect_in_frame(&widget, "#checkbox").await;
        assert_eq!(native.calls("DOM.getDocument")?.len(), page_reads);
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_top_document_failures_remain_fatal() -> TestResult {
        let (native, page) = fixture();
        native
            .session_failures
            .lock()
            .map_err(|_| "poisoned")?
            .insert(
                ("s-page".into(), "DOM.getDocument".into()),
                (
                    false,
                    CdpError::Protocol {
                        code: -32000,
                        message: "top DOM failed".into(),
                    },
                ),
            );
        assert!(matches!(
            page.scan_frames(None).await,
            Err(PageError::Browser(_))
        ));
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_live_detect_finds_active_recaptcha_alongside_hung_ad_iframe() -> TestResult
    {
        use super::super::{
            detect::detect,
            types::{CaptchaKind, ChallengeState, ScanOutcome},
        };

        let anchor_url = "https://www.google.com/recaptcha/api2/anchor?k=instacart-key";

        // Case 1: Hung ad iframe + readable active reCAPTCHA iframe -> detected as Active within
        // the 2s scan budget, with complete == false.
        {
            let (native, page) = fixture();
            *native.top_document.lock().map_err(|_| "poisoned")? = Some(json!({
                "nodeType": 9,
                "backendNodeId": 1,
                "children": [
                    {"nodeName": "IFRAME", "frameId": "hung-ad", "backendNodeId": 5},
                    {"nodeName": "IFRAME", "frameId": "recaptcha", "backendNodeId": 6}
                ]
            }));
            {
                let mut urls = native.child_urls.lock().map_err(|_| "poisoned")?;
                urls.insert("hung-ad".into(), "https://ads.example.test/hung".into());
                urls.insert("recaptcha".into(), anchor_url.into());
            }
            native
                .session_delays
                .lock()
                .map_err(|_| "poisoned")?
                .insert(
                    ("s-hung-ad".into(), "Page.getFrameTree".into()),
                    Duration::from_secs(10),
                );
            {
                let mut evals = native.session_evaluations.lock().map_err(|_| "poisoned")?;
                evals.insert(
                    "s-page".into(),
                    VecDeque::from([
                        Ok(json!({"result": {"value": {"complete": true}}})),
                        Ok(json!({"result": {"value": {
                            "widgets": [{
                                "kind": "recaptcha_v2",
                                "state": "unknown",
                                "invisible": false,
                                "enterprise": false,
                                "sitekey": "instacart-key"
                            }],
                            "candidates": [],
                            "frames": [{"url": anchor_url, "visible": true}],
                            "addresses": [],
                            "checked": null,
                            "expired": false,
                            "complete": true,
                            "top": true,
                            "url": "http://fixture.test"
                        }}})),
                    ]),
                );
                evals.insert(
                    "s-recaptcha".into(),
                    VecDeque::from([Ok(json!({"result": {"value": {
                        "widgets": [],
                        "candidates": [],
                        "frames": [],
                        "addresses": [],
                        "checked": false,
                        "expired": false,
                        "complete": true,
                        "top": false,
                        "url": anchor_url
                    }}}))]),
                );
            }

            let started = Instant::now();
            let detection = detect(&page, Duration::from_secs(2)).await?;
            assert!(started.elapsed() < Duration::from_secs(2));
            assert!(!detection.complete);
            assert_eq!(detection.outcome, ScanOutcome::Detected);
            assert_eq!(detection.challenges.len(), 1);
            assert_eq!(detection.challenges[0].kind, CaptchaKind::RecaptchaV2);
            assert_eq!(detection.challenges[0].state, ChallengeState::Active);
            assert_eq!(
                detection.challenges[0].sitekey.as_deref(),
                Some("instacart-key")
            );
            assert_eq!(
                detection.challenges[0]
                    .frame
                    .as_ref()
                    .map(|f| f.frame_id.as_str()),
                Some("recaptcha")
            );
        }

        // Case 2: Hung ad iframe + no CAPTCHA -> complete == false, ScanOutcome::Unknown (never None).
        {
            let (native, page) = fixture();
            *native.top_document.lock().map_err(|_| "poisoned")? = Some(json!({
                "nodeType": 9,
                "backendNodeId": 1,
                "children": [
                    {"nodeName": "IFRAME", "frameId": "hung-ad", "backendNodeId": 5}
                ]
            }));
            native
                .child_urls
                .lock()
                .map_err(|_| "poisoned")?
                .insert("hung-ad".into(), "https://ads.example.test/hung".into());
            native
                .session_delays
                .lock()
                .map_err(|_| "poisoned")?
                .insert(
                    ("s-hung-ad".into(), "Page.getFrameTree".into()),
                    Duration::from_secs(10),
                );
            native
                .session_evaluations
                .lock()
                .map_err(|_| "poisoned")?
                .insert(
                    "s-page".into(),
                    VecDeque::from([
                        Ok(json!({"result": {"value": {"complete": true}}})),
                        Ok(json!({"result": {"value": {
                            "widgets": [],
                            "candidates": [],
                            "frames": [],
                            "addresses": [],
                            "checked": null,
                            "expired": false,
                            "complete": true,
                            "top": true,
                            "url": "http://fixture.test"
                        }}})),
                    ]),
                );

            let started = Instant::now();
            let detection = detect(&page, Duration::from_secs(2)).await?;
            assert!(started.elapsed() < Duration::from_secs(2));
            assert!(!detection.complete);
            assert_eq!(detection.outcome, ScanOutcome::Unknown);
            assert!(detection.challenges.is_empty());
        }
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_frames_include_closed_shadow_owners_and_document_identity() -> TestResult {
        let (_, page) = fixture();
        let frames = page.frames().await?;
        assert_eq!(frames.len(), 2);
        assert!(frames.contains(&widget()));
        assert_eq!(
            page.frame_parent_ids()
                .await?
                .get("widget")
                .map(String::as_str),
            Some("root")
        );
        assert_eq!(
            page.document().await?,
            DocumentId {
                url: "http://fixture.test".into(),
                loader_id: "main-loader".into()
            }
        );
        Ok(())
    }

    #[test]
    fn tests_that_parent_ids_follow_nested_frame_documents_and_shadow_roots() {
        let document = json!({"children":[{"nodeName":"IFRAME","frameId":"outer","contentDocument":{
            "children":[{"shadowRoots":[{"children":[{"nodeName":"IFRAME","frameId":"inner"}]}]}]
        }}]});
        let mut parents = HashMap::new();
        collect_frame_parents(&document, "top", &mut parents);
        assert_eq!(parents.get("outer").map(String::as_str), Some("top"));
        assert_eq!(parents.get("inner").map(String::as_str), Some("outer"));
    }

    #[test]
    fn tests_that_expired_profile_capabilities_are_closed() {
        for error in [
            TargetError::ProfileGone(browseros_core::BrowserProfileId("gone".into())),
            TargetError::DefaultProfileUnavailable("connection changed".into()),
            TargetError::PinnedWindowClosed(browseros_core::WindowId(1)),
        ] {
            assert_eq!(page_error(error.into()), PageError::Closed);
        }
    }
    #[tokio::test]
    async fn tests_that_closed_shadow_rects_are_translated_and_missing_selectors_return_none()
    -> TestResult {
        let (_, page) = fixture();
        let rect = page
            .query_rect_in_frame(&widget(), "input[type=checkbox]")
            .await?
            .ok_or("missing rect")?;
        assert_eq!(
            rect,
            Rect {
                x: 39.0,
                y: 60.0,
                width: 24.0,
                height: 24.0
            }
        );
        assert_eq!(rect.center(), (51.0, 72.0));
        assert_eq!(page.query_rect_in_frame(&widget(), "#absent").await?, None);
        Ok(())
    }
    #[tokio::test]
    async fn tests_that_screenshot_clips_add_scroll_without_multiplying_by_dpr() -> TestResult {
        let (native, page) = fixture();
        assert_eq!(
            page.screenshot_clip(Rect {
                x: 10.0,
                y: 20.0,
                width: 200.0,
                height: 100.0
            })
            .await?,
            "iVBORw0KGgo="
        );
        let calls = native.calls("Page.captureScreenshot")?;
        assert_eq!(
            calls[0].1["clip"],
            json!({"x":135.0,"y":320.0,"width":200.0,"height":100.0,"scale":1.0})
        );
        assert_eq!(calls[0].1["format"], "png");
        assert!(
            page.screenshot_clip(Rect {
                x: 0.0,
                y: 0.0,
                width: 0.0,
                height: 2.0
            })
            .await
            .is_err()
        );
        Ok(())
    }
    #[tokio::test(start_paused = true)]
    async fn tests_that_clicks_move_press_pause_and_release_on_the_top_page() -> TestResult {
        let (native, page) = fixture();
        page.click_at(60.0, 90.0).await?;
        let calls = native.calls("Input.dispatchMouseEvent")?;
        assert_click_path(
            &calls,
            &[(15.0, 22.5), (30.0, 45.0), (45.0, 67.5), (60.0, 90.0)],
        );
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_invalid_click_points_dispatch_nothing() -> TestResult {
        let (native, page) = fixture();
        for (x, y) in [
            (-1.0, 0.0),
            (0.0, -1.0),
            (f64::NAN, 0.0),
            (0.0, f64::NAN),
            (f64::INFINITY, 0.0),
            (0.0, f64::INFINITY),
        ] {
            assert_eq!(page.click_at(x, y).await, Err(bad("Invalid click point")));
        }
        assert!(native.calls("Input.dispatchMouseEvent")?.is_empty());
        assert_eq!(*page.last_point.lock().await, (0.0, 0.0));
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_each_click_starts_from_the_previous_target() -> TestResult {
        let (native, page) = fixture();
        page.click_at(60.0, 90.0).await?;
        page.click_at(20.0, 10.0).await?;
        let calls = native.calls("Input.dispatchMouseEvent")?;
        assert_eq!(calls.len(), 12);
        assert_click_path(
            &calls[..6],
            &[(15.0, 22.5), (30.0, 45.0), (45.0, 67.5), (60.0, 90.0)],
        );
        assert_click_path(
            &calls[6..],
            &[(50.0, 70.0), (40.0, 50.0), (30.0, 30.0), (20.0, 10.0)],
        );
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_click_at_skips_intermediate_hover_sweep_after_incomplete_frame_scan()
    -> TestResult {
        let (native, page) = fixture();
        page.unresponsive_child_frame.store(true, Ordering::Relaxed);
        page.click_at(60.0, 90.0).await?;
        let calls = native.calls("Input.dispatchMouseEvent")?;
        assert_eq!(
            calls.len(),
            3,
            "direct click should skip intermediate hover points over a hung child frame: {calls:?}"
        );
        assert_eq!(calls[0].1, json!({"type":"mouseMoved","x":60.0,"y":90.0}));
        assert_eq!(calls[1].1["type"], "mousePressed");
        assert_eq!(calls[1].1["x"], 60.0);
        assert_eq!(calls[1].1["y"], 90.0);
        assert_eq!(calls[2].1["type"], "mouseReleased");
        assert_eq!(calls[2].1["x"], 60.0);
        assert_eq!(calls[2].1["y"], 90.0);
        assert_eq!(*page.last_point.lock().await, (60.0, 90.0));
        Ok(())
    }

    fn assert_click_path(calls: &[Call], points: &[(f64, f64); 4]) {
        assert_eq!(calls.len(), 6);
        for (call, (x, y)) in calls[..4].iter().zip(points) {
            assert_eq!(call.1, json!({"type":"mouseMoved","x":x,"y":y}));
        }
        for (call, event) in calls[4..].iter().zip(["mousePressed", "mouseReleased"]) {
            assert_eq!(call.1["type"], event);
            assert_eq!(call.1["x"], points[3].0);
            assert_eq!(call.1["y"], points[3].1);
            assert_eq!(call.1["button"], "left");
            assert_eq!(call.1["clickCount"], 1);
        }
        for pair in calls[..5].windows(2) {
            assert!(pair[1].3.duration_since(pair[0].3) >= Duration::from_millis(12));
        }
        assert!(calls[5].3.duration_since(calls[4].3) >= Duration::from_millis(90));
        assert!(
            calls
                .iter()
                .all(|c| c.2.as_ref().map(SessionId::as_str) == Some("s-page"))
        );
    }

    #[tokio::test]
    #[ignore = "requires the isolated dev browser on 9662 and local fixtures on 9663"]
    async fn tests_that_live_page_clicks_test_widgets_and_captures_pngs() -> TestResult {
        use base64::Engine;
        use browseros_cdp::{CdpClient, ConnectOptions};
        use browseros_core::{Browser, pages::NewPageOptions};
        let output = std::path::PathBuf::from(std::env::var("CAPTCHA_LIVE_OUTPUT_DIR")?);
        std::fs::create_dir_all(&output)?;
        let mut options = ConnectOptions::new(9662);
        options.request_timeout = REQUEST_TIMEOUT;
        let connection = Arc::new(CdpClient::connect(options).await?);
        let browser = Browser::new(connection.clone());
        let mut results = Vec::new();
        for (route, url_part, selector, response_name) in [
            (
                "recaptcha-corrected",
                "/api2/anchor",
                "#recaptcha-anchor",
                "g-recaptcha-response",
            ),
            (
                "turnstile-force",
                "challenges.cloudflare.com",
                "input[type=checkbox]",
                "cf-turnstile-response",
            ),
        ] {
            let id = browser
                .new_page(
                    &format!("http://127.0.0.1:9663/{route}"),
                    NewPageOptions::default(),
                )
                .await?;
            let page = LivePage::new(browser.view().await, id.clone());
            send(&page.top().await?, "Page.bringToFront", json!({})).await?;
            std::fs::write(output.join("live-phase.txt"), format!("{route}: discover"))?;
            let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
            let (frame, rect) = loop {
                let frames_result = page.frames().await;
                if let Ok(frames) = frames_result {
                    std::fs::write(
                        output.join("live-discovery.json"),
                        serde_json::to_vec_pretty(&frames)?,
                    )?;
                    if let Some(frame) = frames
                        .into_iter()
                        .find(|frame| frame.url.contains(url_part))
                    {
                        let ready = page
                            .eval_in_frame(&frame, "document.readyState === 'complete'")
                            .await
                            .ok()
                            == Some(json!(true));
                        match if ready {
                            page.query_rect_in_frame(&frame, selector).await
                        } else {
                            Ok(None)
                        } {
                            Ok(Some(rect)) => break (frame, rect),
                            result => {
                                std::fs::write(
                                    output.join("live-discovery-error.txt"),
                                    format!("query: {result:?}"),
                                )?;
                            }
                        }
                    }
                } else if let Err(error) = frames_result {
                    std::fs::write(
                        output.join("live-discovery-error.txt"),
                        format!("frames: {error:?}"),
                    )?;
                }
                if tokio::time::Instant::now() >= deadline {
                    return Err(format!("{route}: widget did not become inspectable").into());
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            };
            let aria = "document.querySelector('#recaptcha-anchor')?.getAttribute('aria-checked')";
            std::fs::write(output.join("live-phase.txt"), format!("{route}: before"))?;
            let before = if route == "recaptcha-corrected" {
                page.eval_in_frame(&frame, aria).await?
            } else {
                Value::Null
            };
            let response =
                format!("document.querySelector('[name=\"{response_name}\"]')?.value.length ?? 0");
            assert_eq!(page.eval_main(&response).await?, json!(0));
            let (x, y) = rect.center();
            std::fs::write(output.join("live-phase.txt"), format!("{route}: click"))?;
            page.click_at(x, y).await?;
            std::fs::write(output.join("live-phase.txt"), format!("{route}: token"))?;
            let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
            let token_length = loop {
                let length = page
                    .eval_main(&response)
                    .await?
                    .as_u64()
                    .ok_or("invalid token length")?;
                if length > 0 {
                    break length;
                }
                if tokio::time::Instant::now() >= deadline {
                    return Err(format!("{route}: click was not accepted").into());
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            };
            let after = if route == "recaptcha-corrected" {
                std::fs::write(output.join("live-phase.txt"), format!("{route}: checkmark"))?;
                loop {
                    let checked = page.eval_in_frame(&frame, aria).await?;
                    if checked == json!("true") {
                        break checked;
                    }
                    if tokio::time::Instant::now() >= deadline {
                        return Err("reCAPTCHA checkmark did not appear".into());
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            } else {
                Value::Null
            };
            if route == "recaptcha-corrected" {
                assert_eq!(before, json!("false"));
                assert_eq!(after, json!("true"));
            }
            std::fs::write(output.join("live-phase.txt"), format!("{route}: animation"))?;
            page.eval_main(
                "new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(resolve)))",
            )
            .await?;
            std::fs::write(
                output.join("live-phase.txt"),
                format!("{route}: screenshot"),
            )?;
            let clip = frame.rect.ok_or("missing widget viewport")?;
            let png = base64::engine::general_purpose::STANDARD
                .decode(page.screenshot_clip(clip).await?)?;
            assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
            std::fs::write(output.join(format!("live-{route}.png")), &png)?;
            results.push(json!({"fixture":route,"frames":page.frames().await?,"document":page.document().await?,"before":before,"after":after,"tokenLength":token_length,"click":[x,y],"pngBytes":png.len(),"dpr":page.eval_main("devicePixelRatio").await?}));
            std::fs::write(
                output.join("live-results.json"),
                serde_json::to_vec_pretty(&results)?,
            )?;
            browser.close_page(id).await?;
        }
        let id = browser
            .new_page("http://127.0.0.1:9663/nested", NewPageOptions::default())
            .await?;
        let page = LivePage::new(browser.view().await, id.clone());
        send(&page.top().await?, "Page.bringToFront", json!({})).await?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        let frame = loop {
            if let Ok(frames) = page.frames().await
                && let Some(frame) = frames
                    .into_iter()
                    .find(|frame| frame.url.ends_with("/nested-inner"))
            {
                break frame;
            }
            if tokio::time::Instant::now() >= deadline {
                return Err("nested frame was not discovered".into());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        assert_eq!(
            page.eval_in_frame(&frame, "location.href").await?,
            json!("http://localhost:9663/nested-inner")
        );
        let rect = page
            .query_rect_in_frame(&frame, "#inside")
            .await?
            .ok_or("missing nested checkbox")?;
        assert_eq!(
            rect,
            Rect {
                x: 148.0,
                y: 213.0,
                width: 20.0,
                height: 20.0
            }
        );
        let (x, y) = rect.center();
        page.click_at(x, y).await?;
        assert_eq!(
            page.eval_in_frame(&frame, "document.querySelector('#inside').checked")
                .await?,
            json!(true)
        );
        assert_eq!(page.eval_main("document.body.style.height='2000px';scrollTo(0,100);new Promise(resolve=>requestAnimationFrame(()=>resolve(scrollY)))").await?,json!(100));
        let scrolled_frames = page.frames().await?;
        let scrolled_frame = scrolled_frames
            .iter()
            .find(|candidate| candidate.frame_id == frame.frame_id)
            .ok_or("nested frame disappeared")?;
        let scrolled_rect = page
            .query_rect_in_frame(scrolled_frame, "#inside")
            .await?
            .ok_or("missing scrolled checkbox")?;
        assert_eq!(
            scrolled_rect,
            Rect {
                x: 148.0,
                y: 113.0,
                width: 20.0,
                height: 20.0
            }
        );
        let png = base64::engine::general_purpose::STANDARD.decode(
            page.screenshot_clip(scrolled_frame.rect.ok_or("missing scrolled viewport")?)
                .await?,
        )?;
        std::fs::write(output.join("live-nested-scrolled.png"), &png)?;
        results.push(json!({"fixture":"nested-oopif-same-process","frames":scrolled_frames,"checkbox":rect,"scrolledCheckbox":scrolled_rect,"scrollY":100,"checked":true}));
        std::fs::write(
            output.join("live-results.json"),
            serde_json::to_vec_pretty(&results)?,
        )?;
        browser.close_page(id).await?;
        connection.disconnect().await;
        Ok(())
    }
}
