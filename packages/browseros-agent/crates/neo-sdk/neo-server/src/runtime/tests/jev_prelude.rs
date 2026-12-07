//! End-to-end runtime tests for the Jev helpers (`neo.jevFind`, `neo.jevFindAll`, `neo.jevCheck`,
//! `neo.choose`, `neo.stop`) and their hidden legacy aliases (`neo.find`, `neo.findAll`,
//! `neo.check`), covering real QuickJS, `bootstrap.js`, `playwright_prelude.js`, `neo_prelude.js`,
//! the real `Dispatcher`, `builtins::jev_helpers`, and `neo-jev` against a local axum Jev stub.

use std::fs;
use std::future::{self, Future};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use neo_jev::{Jev, JevConfig};
use neo_telemetry::{SpanValue, Telemetry, TelemetryConfig, Vocabulary};
use neo_trace::{Delivery, Effect, ErrorOwner, Outcome, RunId};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::browser::{PageRef, TabsScope};
use crate::builtins;
use crate::dispatch::{
    Dispatcher, ErrorCode, LeafError, Method, MethodSpec, Observation, Observer, OpCtx,
    OperationError, PageChange, PageFact, PageTarget, RegistryBuilder, RunCtx, RunStart,
};
use crate::runtime::{Script, ScriptEnd, ScriptOutcome, run_script};
use crate::telemetry_rig::Scrape;
use crate::test_rig::{TestError, TestRig, on_neo_runtime};
use crate::test_support::FakeCdp;

const BUDGET: Duration = Duration::from_secs(30);

/// Fake browser page state and scripted Jev responses shared by the `jev_prelude` runtime suite.
struct JevPrelude {
    rig: TestRig,
    dispatcher: Arc<Dispatcher>,
    browser: Arc<Mutex<FakeBrowserState>>,
    stub_hits: Arc<AtomicUsize>,
    stub_auth: Arc<Mutex<Vec<String>>>,
    stub_task: JoinHandle<()>,
}

#[derive(Clone)]
struct TabState {
    page: PageRef,
    url: String,
    title: String,
    opener: Option<i64>,
    closed: bool,
    snapshots: Vec<String>,
    snapshot_reads: usize,
}

#[derive(Default)]
struct FakeBrowserState {
    tabs: Vec<TabState>,
    clicks: Vec<(i64, String)>,
    total_snapshots: usize,
}

impl FakeBrowserState {
    fn register(
        &mut self,
        page: PageRef,
        url: &str,
        title: &str,
        opener: Option<i64>,
        snapshots: Vec<String>,
    ) {
        self.tabs.push(TabState {
            page,
            url: url.to_owned(),
            title: title.to_owned(),
            opener,
            closed: false,
            snapshots,
            snapshot_reads: 0,
        });
    }

    fn tab_mut(&mut self, tab: i64) -> Option<&mut TabState> {
        self.tabs.iter_mut().find(|entry| entry.page.tab.0 == tab)
    }

    fn open_facts(&self) -> Vec<PageFact> {
        self.tabs
            .iter()
            .filter(|entry| !entry.closed)
            .map(|entry| PageFact {
                tab: entry.page.tab,
                task_id: None,
                url: Some(entry.url.clone()),
                title: Some(entry.title.clone()),
                closed: false,
                viewport_size: None,
                workers: None,
            })
            .collect()
    }
}

type StubHandler = Arc<dyn Fn(&HeaderMap, &Value, usize) -> (StatusCode, Value) + Send + Sync>;

impl JevPrelude {
    async fn start(enabled: bool, handler: StubHandler) -> Result<Self, TestError> {
        let dir = tempfile::tempdir()?;
        let key_file = dir.path().join("jev.key");
        fs::write(&key_file, "prelude-test-secret-key\n")?;
        Self::start_with_key_file(enabled, &key_file, handler).await
    }

    async fn start_with_key_file(
        enabled: bool,
        key_file: &Path,
        handler: StubHandler,
    ) -> Result<Self, TestError> {
        let rig = TestRig::new().await?;
        let browser = Arc::new(Mutex::new(FakeBrowserState::default()));
        let stub_hits = Arc::new(AtomicUsize::new(0));
        let stub_auth = Arc::new(Mutex::new(Vec::new()));

        let hits_for_route = Arc::clone(&stub_hits);
        let auth_for_route = Arc::clone(&stub_auth);
        let router = Router::new().route(
            "/v1/systemone",
            post(move |headers: HeaderMap, Json(body): Json<Value>| {
                let handler = Arc::clone(&handler);
                let hits = Arc::clone(&hits_for_route);
                let auth = Arc::clone(&auth_for_route);
                async move {
                    let index = hits.fetch_add(1, Ordering::SeqCst);
                    if let Some(value) = headers.get("authorization").and_then(|v| v.to_str().ok())
                    {
                        auth.lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .push(value.to_owned());
                    }
                    let (status, payload) = handler(&headers, &body, index);
                    (status, Json(payload))
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}/v1/systemone", listener.local_addr()?);
        let stub_task = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        let jev = if enabled {
            let key_str = key_file.to_string_lossy().into_owned();
            let config = JevConfig::from_lookup(|name| match name {
                "NEO_JEV_KEY_FILE" => Some(key_str.clone()),
                "NEO_JEV_URL" => Some(url.clone()),
                "NEO_JEV_MODEL" => Some("jev-test".to_owned()),
                _ => None,
            })
            .ok_or("JevConfig::from_lookup must load the test key file")?;
            Some(Arc::new(Jev::new(config)))
        } else {
            None
        };

        let mut registry = RegistryBuilder::default();
        builtins::register_jev(&mut registry, jev.as_ref())?;
        builtins::register_tasks(&mut registry)?;
        registry.define(FakeContextPages(Arc::clone(&browser)))?;
        registry.define(FakePageOpener(Arc::clone(&browser)))?;
        registry.define(FakeAriaSnapshot(Arc::clone(&browser)))?;
        registry.define(FakeLocatorClick(Arc::clone(&browser)))?;
        registry.define(FakePageFrames(Arc::clone(&browser)))?;
        registry.define(FakePageGoto(Arc::clone(&browser), Arc::clone(&rig.fake)))?;
        registry.define(FakePageClose(Arc::clone(&browser)))?;
        registry.define(FakeOpenPopup(Arc::clone(&browser), Arc::clone(&rig.fake)))?;
        registry.define(FakeFailingOp)?;

        let dispatcher = Arc::new(Dispatcher::new(
            registry.build(),
            Vec::new(),
            rig.sink.clone(),
            Arc::clone(&rig.link),
            Arc::clone(&rig.tabs),
            Observer::unrecorded(),
        ));

        Ok(Self {
            rig,
            dispatcher,
            browser,
            stub_hits,
            stub_auth,
            stub_task,
        })
    }

    async fn open_tab(
        &self,
        url: &str,
        title: &str,
        opener: Option<&PageRef>,
        snapshots: Vec<&str>,
    ) -> Result<PageRef, TestError> {
        let page = self.rig.owner_tab_titled(url, title).await?;
        self.browser
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .register(
                page.clone(),
                url,
                title,
                opener.map(|parent| parent.tab.0),
                snapshots.into_iter().map(str::to_owned).collect(),
            );
        Ok(page)
    }

    async fn run_on(
        &self,
        page: Option<&PageRef>,
        code: &str,
    ) -> Result<(Arc<RunCtx>, ScriptEnd), TestError> {
        self.run_on_with_telemetry(page, code, &Telemetry::noop())
            .await
    }

    async fn run_on_with_telemetry(
        &self,
        page: Option<&PageRef>,
        code: &str,
        telemetry: &Telemetry,
    ) -> Result<(Arc<RunCtx>, ScriptEnd), TestError> {
        let view = self.rig.link.view().ok_or("link up")?;
        let start = RunStart {
            id: RunId::new(),
            code: code.to_owned(),
            request_id: None,
            task_id: None,
            host_data: None,
            view,
            deadline: Instant::now() + BUDGET,
            default_page: page.cloned(),
            tabs_scope: TabsScope::Browser,
            access: None,
            telemetry: telemetry.internal_run(),
        };
        let (run, _guard) = RunCtx::start(&self.dispatcher, start);
        let pages = self
            .browser
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .open_facts();
        let script = Script {
            code: code.to_owned(),
            page: page.cloned(),
            pages,
            observed: Some(Observation {
                seq: 1,
                events: 0,
                payload_current: None,
                closes: Vec::new(),
            }),
        };
        let end = run_script(&run, &self.dispatcher, script).await;
        Ok((run, end))
    }

    fn clicks(&self) -> Vec<(i64, String)> {
        self.browser
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clicks
            .clone()
    }

    fn total_snapshots(&self) -> usize {
        self.browser
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .total_snapshots
    }

    fn hits(&self) -> usize {
        self.stub_hits.load(Ordering::SeqCst)
    }
}

impl Drop for JevPrelude {
    fn drop(&mut self) {
        self.stub_task.abort();
    }
}

fn returned(end: ScriptEnd) -> Result<Value, TestError> {
    match end.outcome {
        ScriptOutcome::Returned(value) => Ok(value),
        other => Err(format!("expected Returned, got {other:?}").into()),
    }
}

fn ok_answers(answers: &Value) -> (StatusCode, Value) {
    (
        StatusCode::OK,
        json!({
            "answers": answers,
            "usage": { "input_tokens": 50 }
        }),
    )
}

fn page_tab(input: &Value) -> Result<i64, LeafError> {
    let tab = input
        .get("page")
        .and_then(|p| p.get("tab"))
        .and_then(Value::as_i64)
        .or_else(|| {
            input
                .get("target")
                .and_then(|t| t.get("page"))
                .and_then(|p| p.get("tab"))
                .and_then(Value::as_i64)
        })
        .ok_or_else(|| {
            LeafError::definite(OperationError::script(
                ErrorCode::INVALID_INPUT,
                "missing tab in page brand",
            ))
        })?;
    Ok(tab)
}

struct FakeContextPages(Arc<Mutex<FakeBrowserState>>);
impl Method for FakeContextPages {
    type Input = Value;
    type Output = Value;
    fn spec(&self) -> MethodSpec {
        MethodSpec::new("context.pages", Effect::Read)
    }
    fn target(_input: &Value) -> Option<&PageTarget> {
        None
    }
    fn call(
        &self,
        _op: &OpCtx<Self>,
        _input: Value,
    ) -> impl Future<Output = Result<Value, LeafError>> + Send {
        let pages: Vec<Value> = self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .tabs
            .iter()
            .filter(|entry| !entry.closed)
            .map(|entry| {
                json!({
                    "page": { "$neo": "page", "tab": entry.page.tab.0 },
                    "url": entry.url,
                })
            })
            .collect();
        future::ready(Ok(json!({ "pages": pages })))
    }
}

struct FakePageOpener(Arc<Mutex<FakeBrowserState>>);
impl Method for FakePageOpener {
    type Input = Value;
    type Output = Value;
    fn spec(&self) -> MethodSpec {
        MethodSpec::new("page.opener", Effect::Read)
    }
    fn target(_input: &Value) -> Option<&PageTarget> {
        None
    }
    fn call(
        &self,
        _op: &OpCtx<Self>,
        input: Value,
    ) -> impl Future<Output = Result<Value, LeafError>> + Send {
        let result = page_tab(&input).map(|tab| {
            let opener = self
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .tabs
                .iter()
                .find(|entry| entry.page.tab.0 == tab)
                .and_then(|entry| entry.opener)
                .map(|parent| json!({ "$neo": "page", "tab": parent }));
            json!({ "opener": opener })
        });
        future::ready(result)
    }
}

struct FakeAriaSnapshot(Arc<Mutex<FakeBrowserState>>);
impl Method for FakeAriaSnapshot {
    type Input = Value;
    type Output = Value;
    fn spec(&self) -> MethodSpec {
        MethodSpec::new("page.ariaSnapshot", Effect::Read)
    }
    fn target(_input: &Value) -> Option<&PageTarget> {
        None
    }
    fn call(
        &self,
        _op: &OpCtx<Self>,
        input: Value,
    ) -> impl Future<Output = Result<Value, LeafError>> + Send {
        let result = page_tab(&input).map(|tab| {
            let mut guard = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            guard.total_snapshots += 1;
            let snapshot = guard
                .tab_mut(tab)
                .map(|entry| {
                    let idx = entry
                        .snapshot_reads
                        .min(entry.snapshots.len().saturating_sub(1));
                    entry.snapshot_reads += 1;
                    entry.snapshots.get(idx).cloned().unwrap_or_default()
                })
                .unwrap_or_default();
            json!({ "snapshot": snapshot })
        });
        future::ready(result)
    }
}

struct FakeLocatorClick(Arc<Mutex<FakeBrowserState>>);
impl Method for FakeLocatorClick {
    type Input = Value;
    type Output = Value;
    fn spec(&self) -> MethodSpec {
        MethodSpec::new("locator.click", Effect::Write)
    }
    fn target(_input: &Value) -> Option<&PageTarget> {
        None
    }
    fn call(
        &self,
        _op: &OpCtx<Self>,
        input: Value,
    ) -> impl Future<Output = Result<Value, LeafError>> + Send {
        let result = page_tab(&input).map(|tab| {
            let display = input
                .get("target")
                .and_then(|t| t.get("display"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clicks
                .push((tab, display));
            Value::Null
        });
        future::ready(result)
    }
}

struct FakePageFrames(Arc<Mutex<FakeBrowserState>>);
impl Method for FakePageFrames {
    type Input = Value;
    type Output = Value;
    fn spec(&self) -> MethodSpec {
        MethodSpec::new("page.frames", Effect::Read)
    }
    fn target(_input: &Value) -> Option<&PageTarget> {
        None
    }
    fn call(
        &self,
        _op: &OpCtx<Self>,
        input: Value,
    ) -> impl Future<Output = Result<Value, LeafError>> + Send {
        let url = page_tab(&input)
            .ok()
            .and_then(|tab| {
                self.0
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .tabs
                    .iter()
                    .find(|entry| entry.page.tab.0 == tab)
                    .map(|entry| entry.url.clone())
            })
            .unwrap_or_else(|| "about:blank".to_owned());
        future::ready(Ok(json!({
            "frames": [{ "id": "main", "parent": null, "url": url, "name": "" }]
        })))
    }
}

#[derive(Deserialize)]
struct GotoInput {
    page: PageTarget,
    url: String,
}

struct FakePageGoto(Arc<Mutex<FakeBrowserState>>, Arc<FakeCdp>);
impl Method for FakePageGoto {
    type Input = GotoInput;
    type Output = Value;
    fn spec(&self) -> MethodSpec {
        MethodSpec::new("page.goto", Effect::Write)
    }
    fn target(input: &GotoInput) -> Option<&PageTarget> {
        Some(&input.page)
    }
    async fn call(&self, op: &OpCtx<Self>, input: GotoInput) -> Result<Value, LeafError> {
        let page = op.page()?.clone();
        op.recheck()?;
        op.mark_sent();
        let tab = page.tab;
        let title = {
            let mut guard = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(entry) = guard.tab_mut(tab.0) {
                entry.url.clone_from(&input.url);
                entry.title.clone()
            } else {
                String::new()
            }
        };
        self.1.navigate_tab(tab, &input.url, &title);
        let _ = op.run().view().list_pages().await;
        op.report_page(&page, PageChange::Linked);
        Ok(json!({
            "response": null,
            "url": input.url,
            "frames": [{ "id": "main", "parent": null, "url": input.url, "name": "" }],
            "frameSnapshotAttempted": true,
        }))
    }
}

struct FakePageClose(Arc<Mutex<FakeBrowserState>>);
impl Method for FakePageClose {
    type Input = Value;
    type Output = Value;
    fn spec(&self) -> MethodSpec {
        MethodSpec::new("page.close", Effect::Write)
    }
    fn target(_input: &Value) -> Option<&PageTarget> {
        None
    }
    fn call(
        &self,
        _op: &OpCtx<Self>,
        input: Value,
    ) -> impl Future<Output = Result<Value, LeafError>> + Send {
        let result = page_tab(&input).map(|tab| {
            let mut guard = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(entry) = guard.tab_mut(tab) {
                entry.closed = true;
            }
            Value::Null
        });
        future::ready(result)
    }
}

#[derive(Deserialize)]
struct OpenPopupInput {
    url: String,
    title: String,
    #[serde(default)]
    opener: Option<i64>,
    snapshots: Vec<String>,
}

struct FakeOpenPopup(Arc<Mutex<FakeBrowserState>>, Arc<FakeCdp>);
impl Method for FakeOpenPopup {
    type Input = OpenPopupInput;
    type Output = Value;
    fn spec(&self) -> MethodSpec {
        MethodSpec::new("test.openPopup", Effect::Write)
    }
    fn target(_input: &OpenPopupInput) -> Option<&PageTarget> {
        None
    }
    async fn call(&self, op: &OpCtx<Self>, input: OpenPopupInput) -> Result<Value, LeafError> {
        let tab = self.1.open_tab(&input.url, &input.title);
        let listing = op.run().view().list_pages().await.map_err(|error| {
            LeafError::definite(OperationError::neo(
                ErrorCode::INTERNAL_ERROR,
                error.to_string(),
            ))
        })?;
        let info = listing
            .pages
            .iter()
            .find(|info| info.tab_id == tab)
            .ok_or_else(|| {
                LeafError::definite(OperationError::neo(
                    ErrorCode::INTERNAL_ERROR,
                    "opened popup missing from listing",
                ))
            })?;
        let page = PageRef::from(info);
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .register(
                page,
                &input.url,
                &input.title,
                input.opener,
                input.snapshots,
            );
        Ok(json!({ "tab": tab.0 }))
    }
}

struct FakeFailingOp;
impl Method for FakeFailingOp {
    type Input = Value;
    type Output = Value;
    fn spec(&self) -> MethodSpec {
        MethodSpec::new("test.opFail", Effect::Read)
    }
    fn target(_input: &Value) -> Option<&PageTarget> {
        None
    }
    fn call(
        &self,
        _op: &OpCtx<Self>,
        _input: Value,
    ) -> impl Future<Output = Result<Value, LeafError>> + Send {
        future::ready(Err(LeafError::definite(OperationError::website(
            ErrorCode::CDP_ERROR,
            "real op failure",
        ))))
    }
}

#[test]
fn disabled_jev_refuses_all_five_helpers_without_snapshots_or_http() -> Result<(), TestError> {
    on_neo_runtime(async {
        let env = JevPrelude::start(false, Arc::new(|_, _, _| ok_answers(&json!({})))).await?;
        let tab = env
            .open_tab(
                "https://shop.example/",
                "Shop",
                None,
                vec!["- button \"Go\" [ref=e1]"],
            )
            .await?;

        let (_, end) = env
            .run_on(
                Some(&tab),
                r"
                const results = [];
                const calls = [
                    () => neo.jevFind(page, 'the Go button'),
                    () => neo.jevFindAll(page, 'buttons'),
                    () => neo.jevCheck(page, 'shop page'),
                    () => neo.choose(page, 'tier', ['A', 'B']),
                    () => { neo.stop(page, 'halt'); },
                    () => neo.find(page, 'the Go button'),
                    () => neo.findAll(page, 'buttons'),
                    () => neo.check(page, 'shop page'),
                ];
                for (const fn of calls) {
                    try {
                        await fn();
                        results.push('unexpected_ok');
                    } catch (e) {
                        results.push([e instanceof NeoError, e.owner, e.code, e.delivery, e.retryable]);
                    }
                }
                return results;
                ",
            )
            .await?;
        let value = returned(end)?;
        assert_eq!(
            value,
            json!(vec![
                json!([
                    true,
                    "host",
                    "jev_unavailable",
                    "not_sent",
                    true
                ]);
                8
            ]),
            "every canonical and legacy helper including sync neo.stop throws host/jev_unavailable when disabled"
        );
        let vocabulary = Vocabulary::new(
            env.dispatcher.registry().names(),
            ErrorCode::all().map(ErrorCode::as_str),
        );
        for name in [
            "neo.jevFind",
            "neo.jevFindAll",
            "neo.jevCheck",
            "neo.find",
            "neo.findAll",
            "neo.check",
            "neo.choose",
            "neo.stop",
        ] {
            assert_eq!(
                vocabulary.op_label(name),
                name,
                "disabled registry keeps {name} in telemetry vocabulary"
            );
            assert!(
                !env.dispatcher.registry().is_listed(name),
                "disabled registry keeps {name} hidden"
            );
        }
        assert_eq!(
            env.total_snapshots(),
            0,
            "disabled fast-path takes no snapshots"
        );
        assert_eq!(env.hits(), 0, "disabled Jev makes zero HTTP calls");

        // Uncaught neo.stop when disabled must fail the run as host / jev_unavailable, never { stopped }.
        let (_, uncaught_stop) = env.run_on(Some(&tab), "neo.stop(page, 'nope');").await?;
        let ScriptOutcome::OperationFailed(failure) = uncaught_stop.outcome else {
            return Err(
                format!("expected OperationFailed, got {:?}", uncaught_stop.outcome).into(),
            );
        };
        assert_eq!(
            (failure.error.owner(), failure.error.code()),
            (ErrorOwner::Host, ErrorCode::JEV_UNAVAILABLE)
        );
        Ok(())
    })
}

fn relook_stub() -> StubHandler {
    Arc::new(|_, body, _| {
        let page_text = body["state"]["page"].as_str().unwrap_or("");
        let ask = body["questions"]["pick_0"]["instructions"]["ask"]
            .as_str()
            .unwrap_or("");
        if ask == "the Save button" && page_text.contains("Save") {
            return ok_answers(&json!({
                "pick_0": { "probabilities": { "e2": 0.96, "none": 0.04 } },
                "obstacle": { "probabilities": { "none": 0.99 } }
            }));
        }
        if ask == "the Missing button" {
            return ok_answers(&json!({
                "pick_0": { "probabilities": { "e1": 0.12, "none": 0.88 } },
                "obstacle": { "probabilities": { "none": 0.99 } }
            }));
        }
        ok_answers(&json!({
            "pick_0": { "probabilities": { "e1": 0.05, "none": 0.95 } },
            "obstacle": { "probabilities": { "none": 0.99 } }
        }))
    })
}

#[test]
fn find_relook_reuses_verdict_while_page_unchanged_and_succeeds_on_change() -> Result<(), TestError>
{
    on_neo_runtime(async {
        let env = JevPrelude::start(true, relook_stub()).await?;
        let tab = env
            .open_tab(
                "https://app.example/edit",
                "Editor",
                None,
                vec![
                    "- button \"Cancel\" [ref=e1]",
                    "- button \"Cancel\" [ref=e1]",
                    "- button \"Cancel\" [ref=e1]\n- button \"Save\" [ref=e2]",
                ],
            )
            .await?;

        // Re-look polling loop takes 3 fresh snapshots, reuses the verdict on the unchanged 2nd
        // snapshot (only 2 Jev HTTP calls for 3 snapshots), then clicks e2 when Save appears.
        let hits_before = env.hits();
        let snaps_before = env.total_snapshots();
        let (_, end) = env
            .run_on(
                Some(&tab),
                r"
                const save = await neo.jevFind(page, 'the Save button', { role: 'button', timeout: 2500 });
                await save.click();
                const absent = await neo.jevFind(page, 'the Missing button', { timeout: 0, optional: true });
                return { absent };
                ",
            )
            .await?;
        assert_eq!(returned(end)?, json!({ "absent": null }));
        assert_eq!(
            env.clicks(),
            vec![(tab.tab.0, "locator('aria-ref=e2')".to_owned())]
        );
        assert_eq!(env.total_snapshots() - snaps_before, 4);
        assert_eq!(
            env.hits() - hits_before,
            3,
            "unchanged 2nd Save snapshot reused the 1st verdict instead of repeating a Jev call"
        );

        // Timed find on an unchanging page polls fresh snapshots without repeating paid Jev calls.
        let static_tab = env
            .open_tab(
                "https://app.example/static",
                "Static",
                None,
                vec!["- button \"Cancel\" [ref=e1]"],
            )
            .await?;
        let static_hits = env.hits();
        let static_snaps = env.total_snapshots();
        let (_, static_end) = env
            .run_on(
                Some(&static_tab),
                "return await neo.jevFind(page, 'the Missing button', { timeout: 600, optional: true });",
            )
            .await?;
        assert_eq!(returned(static_end)?, Value::Null);
        assert!(env.total_snapshots() - static_snaps >= 3);
        assert_eq!(
            env.hits() - static_hits,
            1,
            "unchanged page sent only one Jev HTTP call across all polls"
        );
        Ok(())
    })
}

#[test]
fn find_not_found_stops_and_records_stopped_refusal_in_trace() -> Result<(), TestError> {
    on_neo_runtime(async {
        let env = JevPrelude::start(true, relook_stub()).await?;
        let tab = env
            .open_tab(
                "https://app.example/edit",
                "Editor",
                None,
                vec!["- button \"Cancel\" [ref=e1]"],
            )
            .await?;

        let (run, stop_end) = env
            .run_on(
                Some(&tab),
                r"
                console.log('checked editor');
                await neo.jevFind(page, 'the Missing button', { timeout: 0 });
                return 'unreachable';
                ",
            )
            .await?;
        let stopped_value = returned(stop_end)?;
        let stop = &stopped_value["stopped"];
        assert_eq!(stop["call"], "neo.jevFind");
        assert_eq!(stop["why"], "not_found");
        assert_eq!(stop["ask"], "the Missing button");
        assert_eq!(stop["tab"], tab.tab.0);
        assert_eq!(stop["url"], "https://app.example/edit");
        assert!(stop["at"].as_str().is_some_and(|at| at.starts_with("run:")));
        assert!(
            stop["next"].as_str().is_some_and(|n| n.contains(&format!(
                "const page = context.pages().find(p => p.tabId === {})",
                tab.tab.0
            ))),
            "next line must carry the runnable tab lookup: {stop}"
        );
        let log_lines: Vec<String> = serde_json::from_value(stop["log"].clone())?;
        assert!(log_lines.iter().any(|l| l == "checked editor"));
        assert!(log_lines.iter().any(|l| {
            l.contains("[info] neo.jevFind \"the Missing button\" -> stopped: not_found")
        }));

        env.rig.sink.flush().await?;
        let detail = env.rig.store.run(run.id()).await?.ok_or("missing run")?;
        let stopped_op = detail
            .operations
            .iter()
            .find(|op| op.error.as_ref().is_some_and(|e| e.code == "stopped"))
            .ok_or("missing stopped op in trace")?;
        assert_eq!(stopped_op.name, "neo.jevFind");
        assert_eq!(stopped_op.outcome, Some(Outcome::Error));
        assert_eq!(stopped_op.delivery, Some(Delivery::NotSent));
        assert_eq!(
            stopped_op
                .error
                .as_ref()
                .map(|e| (e.owner, e.code.as_str())),
            Some((ErrorOwner::Script, "stopped"))
        );
        assert_eq!(
            stopped_op
                .args
                .as_ref()
                .and_then(|a| a.get("stop"))
                .and_then(|s| s.get("why")),
            Some(&json!("not_found"))
        );
        Ok(())
    })
}

fn ambiguous_and_reuse_stub() -> StubHandler {
    Arc::new(|_, body, _| {
        let ask = body["questions"]["pick_0"]["instructions"]["ask"]
            .as_str()
            .unwrap_or("");
        if ask == "the duplicate field" {
            return ok_answers(&json!({
                "pick_0": { "probabilities": { "e1": 0.65, "e2": 0.25, "none": 0.10 } },
                "obstacle": { "probabilities": { "none": 0.99 } }
            }));
        }
        ok_answers(&json!({
            "pick_0": { "probabilities": { "e1": 0.96, "e2": 0.02, "none": 0.02 } },
            "obstacle": { "probabilities": { "none": 0.99 } }
        }))
    })
}

#[test]
fn find_ambiguous_stops_or_returns_null_when_optional_without_polling() -> Result<(), TestError> {
    on_neo_runtime(async {
        let env = JevPrelude::start(true, ambiguous_and_reuse_stub()).await?;
        let snap = "- textbox \"From\" [ref=e1]\n- textbox \"To\" [ref=e2]";
        let tab = env
            .open_tab("https://flights.example/one", "One", None, vec![snap])
            .await?;

        let before = env.hits();
        let (_, amb_end) = env
            .run_on(
                Some(&tab),
                "return await neo.jevFind(page, 'the duplicate field', { timeout: 2000 });",
            )
            .await?;
        assert_eq!(env.hits() - before, 1, "ambiguous must not poll/retry");
        let amb = returned(amb_end)?;
        assert_eq!(amb["stopped"]["why"], "ambiguous");
        assert_eq!(
            amb["stopped"]["lookalikes"],
            json!([
                { "is": "textbox \"From\"", "p": 0.65, "ref": "e1" },
                { "is": "textbox \"To\"", "p": 0.25, "ref": "e2" }
            ])
        );

        let before_opt = env.hits();
        let (_, amb_opt_end) = env
            .run_on(
                Some(&tab),
                r"
                const split = await neo.jevFind(page, 'the duplicate field', { timeout: 2000, optional: true });
                await neo.jevFind(page, 'first ask', { timeout: 0 });
                const reused = await neo.jevFind(page, 'second ask', { timeout: 2000, optional: true });
                return { split, reused };
                ",
            )
            .await?;
        assert_eq!(
            env.hits() - before_opt,
            3,
            "optional ambiguous (split or reused) returns null immediately without polling"
        );
        assert_eq!(
            returned(amb_opt_end)?,
            json!({ "split": null, "reused": null })
        );
        Ok(())
    })
}

#[test]
fn find_per_tab_picks_detect_reuse_and_reset_on_navigation() -> Result<(), TestError> {
    on_neo_runtime(async {
        let env = JevPrelude::start(true, ambiguous_and_reuse_stub()).await?;
        let snap = "- textbox \"From\" [ref=e1]\n- textbox \"To\" [ref=e2]";
        let tab_a = env
            .open_tab("https://flights.example/one", "One", None, vec![snap])
            .await?;
        let tab_b = env
            .open_tab("https://flights.example/two", "Two", None, vec![snap])
            .await?;

        let (_, reuse_end) = env
            .run_on(
                Some(&tab_a),
                &format!(
                    r"
                    const first = await neo.jevFind(page, 'first ask', {{ timeout: 0 }});
                    await first.click();
                    const other = context.pages().find(p => p.tabId === {});
                    const onOther = await neo.jevFind(other, 'different ask', {{ timeout: 0 }});
                    await onOther.click();
                    let reusedStop = null;
                    try {{
                        await neo.jevFind(page, 'different ask', {{ timeout: 0 }});
                    }} catch (e) {{
                        reusedStop = e.stop ?? null;
                    }}
                    await page.goto('https://flights.example/fresh');
                    const afterNav = await neo.jevFind(page, 'different ask', {{ timeout: 0 }});
                    await afterNav.click();
                    return {{ reusedWhy: reusedStop?.why, reusedNext: reusedStop?.next }};
                    ",
                    tab_b.tab.0
                ),
            )
            .await?;
        let reuse_val = returned(reuse_end)?;
        assert_eq!(reuse_val["reusedWhy"], "ambiguous", "{reuse_val}");
        assert!(
            reuse_val["reusedNext"]
                .as_str()
                .is_some_and(|n| n.contains("Already picked for \"first ask\"")),
            "reuse next hint should name the earlier ask: {reuse_val}"
        );
        assert_eq!(
            env.clicks(),
            vec![
                (tab_a.tab.0, "locator('aria-ref=e1')".to_owned()),
                (tab_b.tab.0, "locator('aria-ref=e1')".to_owned()),
                (tab_a.tab.0, "locator('aria-ref=e1')".to_owned()),
            ]
        );
        Ok(())
    })
}

fn multi_verb_stub() -> StubHandler {
    Arc::new(move |_, body, _| {
        let Some(map) = body["questions"].as_object() else {
            return ok_answers(&json!({}));
        };
        if map.contains_key("claim") {
            let instr = map["claim"]["instructions"].as_str().unwrap_or("");
            let page_text = body["state"]["page"].as_str().unwrap_or("");
            let p = if instr.contains("always unsure") {
                0.50
            } else if instr.contains("becomes ready") {
                if page_text.contains("Ready") {
                    0.95
                } else {
                    0.08
                }
            } else if instr.contains("checkout shown") {
                0.94
            } else {
                0.04
            };
            return ok_answers(&json!({
                "claim": { "noul": p },
                "obstacle": { "probabilities": { "none": 0.99 } }
            }));
        }
        if map.contains_key("choose") {
            let ask = map["choose"]["instructions"]["ask"].as_str().unwrap_or("");
            let probs = if ask == "clear cabin" {
                json!({ "o0": 0.05, "o1": 0.88, "o2": 0.07 })
            } else {
                json!({ "o0": 0.55, "o1": 0.30, "o2": 0.15 })
            };
            return ok_answers(&json!({
                "choose": { "probabilities": probs },
                "obstacle": { "probabilities": { "none": 0.99 } }
            }));
        }
        let mut answers = Map::new();
        answers.insert(
            "obstacle".to_owned(),
            json!({ "probabilities": { "none": 0.99 } }),
        );
        for (id, q) in map {
            if id == "obstacle" {
                continue;
            }
            let instr = q["instructions"].as_str().unwrap_or("");
            let p = if instr.contains("unsure items") {
                if id == "e2" { 0.50 } else { 0.90 }
            } else if instr.contains("no matches") {
                0.05
            } else if id == "e1" || id == "e3" {
                0.92
            } else {
                0.08
            };
            answers.insert(id.clone(), json!({ "noul": p }));
        }
        ok_answers(&Value::Object(answers))
    })
}

#[test]
fn find_all_check_choose_and_sync_stop_cover_success_and_stop_cases() -> Result<(), TestError> {
    on_neo_runtime(async {
        let env = JevPrelude::start(true, multi_verb_stub()).await?;
        let snap = "- button \"Add A\" [ref=e1]\n- button \"Details\" [ref=e2]\n- button \"Add B\" [ref=e3]";
        let tab = env
            .open_tab("https://shop.example/list", "List", None, vec![snap])
            .await?;

        let (_, ok_end) = env
            .run_on(
                Some(&tab),
                r"
                const addButtons = await neo.jevFindAll(page, 'Add buttons', { role: 'button' });
                for (const b of addButtons) await b.click();
                const none = await neo.jevFindAll(page, 'no matches', { role: 'button' });
                const isCheckout = await neo.jevCheck(page, 'checkout shown');
                const isError = await neo.jevCheck(page, 'error banner');
                const cabin = await neo.choose(page, 'clear cabin', ['Basic', 'Economy', 'Business']);
                let caughtStop = null;
                try {
                    neo.stop(page, 'caught locally');
                } catch (e) {
                    caughtStop = { neo: e instanceof NeoError, code: e.code, why: e.stop?.why, ask: e.stop?.ask };
                }
                return { count: addButtons.length, none: none.length, isCheckout, isError, cabin, caughtStop };
                ",
            )
            .await?;
        assert_eq!(
            returned(ok_end)?,
            json!({
                "count": 2,
                "none": 0,
                "isCheckout": true,
                "isError": false,
                "cabin": "Economy",
                "caughtStop": { "neo": true, "code": "stopped", "why": "script", "ask": "caught locally" }
            })
        );
        assert_eq!(
            env.clicks(),
            vec![
                (tab.tab.0, "locator('aria-ref=e1')".to_owned()),
                (tab.tab.0, "locator('aria-ref=e3')".to_owned()),
            ],
            "findAll returns locators in page order"
        );

        for (code, expected_call, expected_why) in [
            (
                "await neo.jevFindAll(page, 'unsure items');",
                "neo.jevFindAll",
                "unsure",
            ),
            (
                "await neo.jevCheck(page, 'always unsure');",
                "neo.jevCheck",
                "unsure",
            ),
            (
                "await neo.choose(page, 'unclear cabin', ['A', 'B', 'C']);",
                "neo.choose",
                "unsure",
            ),
            ("neo.stop(page, 'not a hub page');", "neo.stop", "script"),
        ] {
            let (_, end) = env.run_on(Some(&tab), code).await?;
            let val = returned(end)?;
            assert_eq!(val["stopped"]["call"], expected_call, "{code}: {val}");
            assert_eq!(val["stopped"]["why"], expected_why, "{code}: {val}");
        }
        Ok(())
    })
}

#[test]
fn timed_check_reuses_verdict_while_page_unchanged_and_rechecks_on_change() -> Result<(), TestError>
{
    on_neo_runtime(async {
        let env = JevPrelude::start(true, multi_verb_stub()).await?;
        let poll_tab = env
            .open_tab(
                "https://shop.example/status",
                "Status",
                None,
                vec![
                    "- text \"Loading\"",
                    "- text \"Loading\"",
                    "- text \"Ready\"",
                ],
            )
            .await?;

        let poll_hits = env.hits();
        let poll_snaps = env.total_snapshots();
        let (_, ready_end) = env
            .run_on(
                Some(&poll_tab),
                "return await neo.jevCheck(page, 'becomes ready', { timeout: 2500 });",
            )
            .await?;
        assert_eq!(returned(ready_end)?, json!(true));
        assert_eq!(
            env.total_snapshots() - poll_snaps,
            3,
            "3 fresh snapshots taken"
        );
        assert_eq!(
            env.hits() - poll_hits,
            2,
            "unchanged 2nd snapshot reused verdict"
        );

        let idle_tab = env
            .open_tab(
                "https://shop.example/idle",
                "Idle",
                None,
                vec!["- text \"Waiting\""],
            )
            .await?;
        let idle_hits = env.hits();
        let idle_snaps = env.total_snapshots();
        let (_, idle_end) = env
            .run_on(
                Some(&idle_tab),
                "return await neo.jevCheck(page, 'error banner', { timeout: 600 });",
            )
            .await?;
        assert_eq!(returned(idle_end)?, json!(false));
        assert!(env.total_snapshots() - idle_snaps >= 3);
        assert_eq!(
            env.hits() - idle_hits,
            1,
            "unchanged check sent only one Jev call"
        );
        Ok(())
    })
}

#[test]
fn transport_faults_jev_down_and_too_big_produce_normal_stops_without_leaking_key()
-> Result<(), TestError> {
    on_neo_runtime(async {
        let handler: StubHandler = Arc::new(|_, _, _| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "detail": { "error_type": "upstream_boom" } }),
            )
        });
        let env = JevPrelude::start(true, handler).await?;
        let normal_tab = env
            .open_tab(
                "https://down.example/",
                "Down",
                None,
                vec!["- button \"Go\" [ref=e1]"],
            )
            .await?;
        let (_, down_end) = env
            .run_on(
                Some(&normal_tab),
                "await neo.jevFind(page, 'the Go button', { timeout: 0 });",
            )
            .await?;
        let down_json = serde_json::to_string(&returned(down_end)?)?;
        assert!(!down_json.contains("prelude-test-secret-key"));
        let down_val: Value = serde_json::from_str(&down_json)?;
        assert_eq!(down_val["stopped"]["why"], "jev_down");

        // Snapshot > HARD_CAP (240_000 tokens * 2.4 chars ≈ 576_000 chars) triggers too_big before HTTP.
        let huge = format!("- button \"Go\" [ref=e1]\n{}", "x".repeat(650_000));
        let big_tab = env
            .open_tab("https://huge.example/", "Huge", None, vec![&huge])
            .await?;
        let hits_before = env.hits();
        let (_, big_end) = env
            .run_on(
                Some(&big_tab),
                "await neo.jevFind(page, 'the Go button', { timeout: 0 });",
            )
            .await?;
        assert_eq!(env.hits(), hits_before, "too_big fails before HTTP");
        assert_eq!(returned(big_end)?["stopped"]["why"], "too_big");
        Ok(())
    })
}

#[test]
fn forged_and_edited_stops_cannot_spoof_or_mutate_the_stop_result() -> Result<(), TestError> {
    on_neo_runtime(async {
        let env = JevPrelude::start(true, Arc::new(|_, _, _| ok_answers(&json!({})))).await?;
        let tab = env
            .open_tab(
                "https://sec.example/",
                "Sec",
                None,
                vec!["- button \"Go\" [ref=e1]"],
            )
            .await?;

        // 1. Forged NeoError with code: 'stopped' and .stop stays a normal script error.
        let (_, forged) = env
            .run_on(
                Some(&tab),
                r"
                const e = new NeoError({ code: 'stopped', owner: 'script', delivery: 'not_sent', retryable: true, message: 'fake' });
                e.stop = { ask: 'fake', at: 'run:1:1', call: 'neo.stop', log: [], lookalikes: [], next: 'fake', tab: 1, url: '', why: 'script' };
                throw e;
                ",
            )
            .await?;
        assert!(
            matches!(forged.outcome, ScriptOutcome::Failed(_)),
            "forged stop must fail: {forged:?}"
        );

        // 2. Real op error mutated to code: 'stopped' still settles as that op's real failure.
        let (_, mutated_op) = env
            .run_on(
                Some(&tab),
                r"
                try {
                    await __neo.invoke('test.opFail', {});
                } catch (e) {
                    e.code = 'stopped';
                    e.stop = { ask: 'fake', at: 'run:1:1', call: 'neo.stop', log: [], lookalikes: [], next: 'fake', tab: 1, url: '', why: 'script' };
                    throw e;
                }
                ",
            )
            .await?;
        let ScriptOutcome::OperationFailed(op_failure) = mutated_op.outcome else {
            return Err(format!(
                "mutated op error must stay failed, got {:?}",
                mutated_op.outcome
            )
            .into());
        };
        assert_eq!(
            (op_failure.error.owner(), op_failure.error.code()),
            (ErrorOwner::Website, ErrorCode::CDP_ERROR)
        );

        // 3. Post-start `__neo.provide` never receives the private `internal` object.
        let (_, provide_probe) = env
            .run_on(
                Some(&tab),
                r"
                let got = 'unset';
                __neo.provide('evil', (_init, _built, internal) => { got = typeof internal; });
                return got;
                ",
            )
            .await?;
        assert_eq!(returned(provide_probe)?, json!("unset"));

        // 4. Editing a genuine stop error's `.stop` and rethrowing still settles with the pristine snapshot.
        let (_, edited) = env
            .run_on(
                Some(&tab),
                r"
                try {
                    neo.stop(page, 'original reason');
                } catch (e) {
                    e.stop.why = 'tampered';
                    e.stop.ask = 'tampered';
                    e.stop.tab = 999999;
                    e.stop.log.push('injected');
                    throw e;
                }
                ",
            )
            .await?;
        let val = returned(edited)?;
        assert_eq!(val["stopped"]["why"], "script");
        assert_eq!(val["stopped"]["ask"], "original reason");
        assert_eq!(val["stopped"]["tab"], tab.tab.0);
        let logs: Vec<String> = serde_json::from_value(val["stopped"]["log"].clone())?;
        assert!(!logs.iter().any(|l| l == "injected"));
        Ok(())
    })
}

#[test]
fn stop_log_is_capped_to_newest_40_lines_and_4000_characters() -> Result<(), TestError> {
    on_neo_runtime(async {
        let env = JevPrelude::start(true, Arc::new(|_, _, _| ok_answers(&json!({})))).await?;
        let tab = env
            .open_tab("https://log.example/", "Log", None, vec![])
            .await?;

        let (_, lines_end) = env
            .run_on(
                Some(&tab),
                r"
                for (let i = 0; i < 60; i++) console.log('line-' + String(i).padStart(2, '0'));
                neo.stop(page, 'line cap');
                ",
            )
            .await?;
        let lines: Vec<String> =
            serde_json::from_value(returned(lines_end)?["stopped"]["log"].clone())?;
        assert_eq!(lines.len(), 40);
        assert_eq!(lines.first().map(String::as_str), Some("line-21"));
        assert_eq!(
            lines.last().map(String::as_str),
            Some("[info] neo.stop \"line cap\" -> stopped: script")
        );

        let (_, chars_end) = env
            .run_on(
                Some(&tab),
                r"
                for (let i = 0; i < 25; i++) console.log('m' + String(i).padStart(2, '0') + ':' + 'a'.repeat(300));
                neo.stop(page, 'char cap');
                ",
            )
            .await?;
        let char_lines: Vec<String> =
            serde_json::from_value(returned(chars_end)?["stopped"]["log"].clone())?;
        let total_chars: usize = char_lines.iter().map(|l| l.chars().count()).sum();
        assert!(
            total_chars <= 4_000,
            "stopped.log exceeded 4,000 chars: {total_chars}"
        );
        assert!(char_lines.len() < 25, "older lines should be dropped");
        assert!(
            char_lines.iter().any(|l| l.starts_with("m24:")),
            "newest script line kept"
        );
        assert_eq!(
            char_lines.last().map(String::as_str),
            Some("[info] neo.stop \"char cap\" -> stopped: script")
        );
        Ok(())
    })
}

fn popup_stub() -> StubHandler {
    Arc::new(|_, body, _| {
        let ask = body["questions"]["pick_0"]["instructions"]["ask"]
            .as_str()
            .unwrap_or("");
        let probs = match ask {
            "the ambiguous pay button" => {
                json!({ "e541": 0.70, "e542": 0.22, "none": 0.08 })
            }
            "the Pay button" => json!({ "e99": 0.97, "none": 0.03 }),
            "the Confirm button" => json!({ "e77": 0.97, "none": 0.03 }),
            _ => json!({ "e10": 0.97, "none": 0.03 }),
        };
        ok_answers(&json!({
            "pick_0": { "probabilities": probs },
            "obstacle": { "probabilities": { "none": 0.99 } }
        }))
    })
}

#[test]
fn popups_opened_in_this_run_are_followed_nested_and_fall_back_when_closed() -> Result<(), TestError>
{
    on_neo_runtime(async {
        let env = JevPrelude::start(true, popup_stub()).await?;
        let tab_a = env
            .open_tab(
                "https://site.example/main",
                "Main",
                None,
                vec!["- button \"Start\" [ref=e10]"],
            )
            .await?;
        // A leftover popup from an earlier run is already open when this run starts.
        let _old_popup = env
            .open_tab(
                "https://site.example/old-popup",
                "Old Popup",
                Some(&tab_a),
                vec!["- button \"Stale\" [ref=e888]"],
            )
            .await?;

        let (_, end) = env
            .run_on(
                Some(&tab_a),
                r#"
                // Before opening a popup in this run, `page` stays on tab A (not old_popup).
                await (await neo.jevFind(page, 'the Start button', { timeout: 0 })).click();
                // Open popup B from A, nested popup C from B, and an unrelated tab during this run.
                const b = await __neo.invoke('test.openPopup', {
                    url: 'https://site.example/popup-1',
                    title: 'Popup 1',
                    opener: page.tabId,
                    snapshots: ['- button "Confirm" [ref=e77]'],
                });
                const c = await __neo.invoke('test.openPopup', {
                    url: 'https://site.example/popup-2',
                    title: 'Popup 2',
                    opener: b.tab,
                    snapshots: ['- button "Pay" [ref=e99]\n- button "Pay card 1" [ref=e541]\n- button "Pay card 2" [ref=e542]'],
                });
                await __neo.invoke('test.openPopup', {
                    url: 'https://other.example/unrelated',
                    title: 'Unrelated',
                    snapshots: ['- button "Wrong" [ref=e999]'],
                });
                // Follows nested popup C (ignoring unrelated tab and old_popup).
                await (await neo.jevFind(page, 'the Pay button', { timeout: 0 })).click();
                let syncTab = null;
                try { neo.stop(page, 'check active popup'); } catch (e) { syncTab = e.stop?.tab; }
                // Close C mid-run -> falls back to B; close B mid-run -> falls back to A.
                await __neo.invoke('page.close', { page: { $neo: 'page', tab: c.tab } });
                await (await neo.jevFind(page, 'the Confirm button', { timeout: 0 })).click();
                await __neo.invoke('page.close', { page: { $neo: 'page', tab: b.tab } });
                await (await neo.jevFind(page, 'the Start button', { timeout: 0 })).click();
                return { b: b.tab, c: c.tab, syncTab };
                "#,
            )
            .await?;
        let val = returned(end)?;
        let tab_b = val["b"].as_i64().ok_or("b tab")?;
        let tab_c = val["c"].as_i64().ok_or("c tab")?;
        assert_eq!(val["syncTab"], json!(tab_c));
        assert_eq!(
            env.clicks(),
            vec![
                (tab_a.tab.0, "locator('aria-ref=e10')".to_owned()),
                (tab_c, "locator('aria-ref=e99')".to_owned()),
                (tab_b, "locator('aria-ref=e77')".to_owned()),
                (tab_a.tab.0, "locator('aria-ref=e10')".to_owned()),
            ]
        );
        Ok(())
    })
}

#[test]
fn earlier_run_popups_do_not_hijack_page_and_verbatim_next_line_clicks_lookalike()
-> Result<(), TestError> {
    on_neo_runtime(async {
        let env = JevPrelude::start(true, popup_stub()).await?;
        let tab_a = env
            .open_tab(
                "https://site.example/main",
                "Main",
                None,
                vec!["- button \"Start\" [ref=e10]"],
            )
            .await?;

        // Run 1 opens popup C (nested under B) and hits an ambiguous stop on C.
        let (_, amb_end) = env
            .run_on(
                Some(&tab_a),
                r#"
                const b = await __neo.invoke('test.openPopup', {
                    url: 'https://site.example/popup-1',
                    title: 'Popup 1',
                    opener: page.tabId,
                    snapshots: ['- button "Confirm" [ref=e77]'],
                });
                await __neo.invoke('test.openPopup', {
                    url: 'https://site.example/popup-2',
                    title: 'Popup 2',
                    opener: b.tab,
                    snapshots: ['- button "Pay card 1" [ref=e541]\n- button "Pay card 2" [ref=e542]'],
                });
                await neo.jevFind(page, 'the ambiguous pay button', { timeout: 0 });
                "#,
            )
            .await?;
        let amb_stop = returned(amb_end)?;
        let tab_c = amb_stop["stopped"]["tab"].as_i64().ok_or("popup tab")?;
        assert_eq!(amb_stop["stopped"]["url"], "https://site.example/popup-2");
        let next_text = amb_stop["stopped"]["next"].as_str().ok_or("missing next")?;
        let start = next_text
            .find("const page = ")
            .ok_or("missing const page line")?;
        let after = next_text.get(start..).ok_or("slice")?;
        let verbatim_stmt = after
            .get(..after.find(". ").ok_or("missing stmt end")?)
            .ok_or("stmt")?;
        let lookalike_ref = amb_stop["stopped"]["lookalikes"][0]["ref"]
            .as_str()
            .ok_or("missing lookalike ref")?;
        assert_eq!(lookalike_ref, "e541");

        // Run 2 executes `stop.next` verbatim to click lookalike e541 on C.
        let followup = format!(
            "{verbatim_stmt};\nawait page.getByRef({}).click();\nreturn page.tabId;",
            serde_json::to_string(lookalike_ref)?
        );
        let (_, followup_end) = env.run_on(Some(&tab_a), &followup).await?;
        assert_eq!(returned(followup_end)?, json!(tab_c));
        assert_eq!(
            env.clicks().last(),
            Some(&(tab_c, "locator('aria-ref=e541')".to_owned()))
        );

        // Run 3 starts with B and C already open from Run 1; `neo.jevFind(page, ...)` stays on tab A.
        let (_, stay_end) = env
            .run_on(
                Some(&tab_a),
                "await (await neo.jevFind(page, 'the Start button', { timeout: 0 })).click();",
            )
            .await?;
        returned(stay_end)?;
        assert_eq!(
            env.clicks().last(),
            Some(&(tab_a.tab.0, "locator('aria-ref=e10')".to_owned())),
            "earlier-run popups must not hijack the target tab in a later run"
        );
        Ok(())
    })
}

#[test]
fn key_rotation_after_401_retries_once_and_persists_new_key_without_leaks() -> Result<(), TestError>
{
    on_neo_runtime(async {
        const OLD_KEY: &str = "runtime-stale-secret-aaa";
        const NEW_KEY: &str = "runtime-fresh-secret-bbb";

        let dir = tempfile::tempdir()?;
        let key_file = dir.path().join("jev.key");
        fs::write(&key_file, format!("{OLD_KEY}\n"))?;
        let key_for_stub = key_file.clone();

        let handler: StubHandler = Arc::new(move |headers, _, index| {
            let auth = headers
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            if index == 0 && auth == format!("Bearer {OLD_KEY}") {
                let _ = fs::write(&key_for_stub, format!("{NEW_KEY}\n"));
                return (
                    StatusCode::UNAUTHORIZED,
                    json!({ "detail": { "error_type": "invalid_key" } }),
                );
            }
            if auth != format!("Bearer {NEW_KEY}") {
                return (
                    StatusCode::UNAUTHORIZED,
                    json!({ "detail": { "error_type": "invalid_key" } }),
                );
            }
            ok_answers(&json!({
                "pick_0": { "probabilities": { "e1": 0.98, "none": 0.02 } },
                "obstacle": { "probabilities": { "none": 0.99 } }
            }))
        });

        let env = JevPrelude::start_with_key_file(true, &key_file, handler).await?;
        let tab = env
            .open_tab(
                "https://rotate.example/",
                "Rotate",
                None,
                vec!["- button \"Go\" [ref=e1]"],
            )
            .await?;

        let (run, end) = env
            .run_on(
                Some(&tab),
                r"
                const first = await neo.jevFind(page, 'the Go button', { timeout: 0 });
                await first.click();
                const second = await neo.jevFind(page, 'the Go button', { timeout: 0 });
                await second.click();
                return 'rotated';
                ",
            )
            .await?;
        let logs = format!("{:?}", end.logs);
        let value = returned(end)?;
        assert_eq!(value, json!("rotated"));
        assert!(!logs.contains(OLD_KEY) && !logs.contains(NEW_KEY));
        assert_eq!(
            env.hits(),
            3,
            "first call 401+retry (2) + second call direct with new key (1)"
        );
        assert_eq!(
            env.stub_auth
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
            vec![
                format!("Bearer {OLD_KEY}"),
                format!("Bearer {NEW_KEY}"),
                format!("Bearer {NEW_KEY}"),
            ]
        );
        env.rig.sink.flush().await?;
        let detail = env.rig.store.run(run.id()).await?.ok_or("missing run")?;
        let trace_dump = format!("{detail:?}");
        assert!(!trace_dump.contains(OLD_KEY) && !trace_dump.contains(NEW_KEY));
        Ok(())
    })
}

fn legacy_compat_stub() -> StubHandler {
    Arc::new(|_, body, _| {
        let Some(map) = body["questions"].as_object() else {
            return ok_answers(&json!({}));
        };
        if map.contains_key("pick_0") {
            let ask = map["pick_0"]["instructions"]["ask"].as_str().unwrap_or("");
            let probs = if ask == "the Missing button" {
                json!({ "e1": 0.08, "none": 0.92 })
            } else {
                json!({ "e1": 0.96, "e2": 0.02, "none": 0.02 })
            };
            return ok_answers(&json!({
                "pick_0": { "probabilities": probs },
                "obstacle": { "probabilities": { "none": 0.99 } }
            }));
        }
        if map.contains_key("claim") {
            let instr = map["claim"]["instructions"].as_str().unwrap_or("");
            let p = if instr.contains("always unsure") {
                0.50
            } else {
                0.95
            };
            return ok_answers(&json!({
                "claim": { "noul": p },
                "obstacle": { "probabilities": { "none": 0.99 } }
            }));
        }
        let mut answers = Map::new();
        answers.insert(
            "obstacle".to_owned(),
            json!({ "probabilities": { "none": 0.99 } }),
        );
        for (id, q) in map {
            if id == "obstacle" {
                continue;
            }
            let instr = q["instructions"].as_str().unwrap_or("");
            let p = if instr.contains("unsure items") {
                if id == "e2" { 0.50 } else { 0.90 }
            } else if id == "e1" || id == "e3" {
                0.92
            } else {
                0.08
            };
            answers.insert(id.clone(), json!({ "noul": p }));
        }
        ok_answers(&Value::Object(answers))
    })
}

#[test]
fn legacy_aliases_preserve_js_happy_paths_logs_and_traces() -> Result<(), TestError> {
    on_neo_runtime(async {
        let env = JevPrelude::start(true, legacy_compat_stub()).await?;
        let registry = env.dispatcher.registry();
        for name in ["neo.jevFind", "neo.jevFindAll", "neo.jevCheck"] {
            assert!(registry.is_listed(name), "canonical {name} must be listed");
        }
        for legacy in ["neo.find", "neo.findAll", "neo.check"] {
            assert!(
                !registry.is_listed(legacy),
                "legacy alias {legacy} must stay hidden"
            );
        }

        let snap = "- button \"Add A\" [ref=e1]\n- button \"Details\" [ref=e2]\n- button \"Add B\" [ref=e3]";
        let tab = env
            .open_tab("https://shop.example/legacy", "Legacy", None, vec![snap])
            .await?;

        let (ok_run, ok_end) = env
            .run_on(
                Some(&tab),
                r"
                const keys = Object.keys(neo);
                const one = await neo.find(page, 'Add A', { role: 'button', timeout: 0 });
                await one.click();
                const many = await neo.findAll(page, 'Add buttons', { role: 'button' });
                const ready = await neo.check(page, 'checkout shown');
                return { keys, many: many.length, ready };
                ",
            )
            .await?;
        let (ok_log_lines, _) = ok_end.logs.into_parts();
        let ok_logs: Vec<String> = ok_log_lines.into_iter().map(|entry| entry.text).collect();
        let ScriptOutcome::Returned(ok_value) = ok_end.outcome else {
            return Err(format!("expected Returned, got {:?}", ok_end.outcome).into());
        };
        assert_eq!(ok_value["many"], json!(2));
        assert_eq!(ok_value["ready"], json!(true));
        let neo_keys: Vec<String> = serde_json::from_value(ok_value["keys"].clone())?;
        for canonical in ["jevFind", "jevFindAll", "jevCheck", "choose", "stop"] {
            assert!(
                neo_keys.iter().any(|k| k == canonical),
                "Object.keys(neo) must list canonical {canonical}: {neo_keys:?}"
            );
        }
        for legacy in ["find", "findAll", "check"] {
            assert!(
                !neo_keys.iter().any(|k| k == legacy),
                "Object.keys(neo) must hide legacy alias {legacy}: {neo_keys:?}"
            );
        }
        assert_eq!(
            ok_logs.len(),
            3,
            "legacy happy paths must emit only their 3 info lines with no warnings: {ok_logs:?}"
        );
        for (line, prefix) in ok_logs.iter().zip([
            "neo.find \"Add A\" -> e1",
            "neo.findAll \"Add buttons\" -> 2 matches",
            "neo.check \"checkout shown\" -> true",
        ]) {
            assert!(
                line.starts_with(prefix),
                "expected `{prefix}`, got `{line}`"
            );
        }
        env.rig.sink.flush().await?;
        let ok_detail = env.rig.store.run(ok_run.id()).await?.ok_or("missing run")?;
        let ok_op_names: Vec<&str> = ok_detail
            .operations
            .iter()
            .map(|op| op.name.as_str())
            .collect();
        for legacy in ["neo.find", "neo.findAll", "neo.check"] {
            assert!(
                ok_op_names.contains(&legacy),
                "trace must record legacy op name {legacy}: {ok_op_names:?}"
            );
        }
        Ok(())
    })
}

#[test]
fn legacy_aliases_preserve_stop_calls_logs_and_traces() -> Result<(), TestError> {
    on_neo_runtime(async {
        let env = JevPrelude::start(true, legacy_compat_stub()).await?;
        let snap = "- button \"Add A\" [ref=e1]\n- button \"Details\" [ref=e2]\n- button \"Add B\" [ref=e3]";
        let tab = env
            .open_tab("https://shop.example/legacy", "Legacy", None, vec![snap])
            .await?;

        for (code, expected_call, expected_why, expected_log) in [
            (
                "await neo.find(page, 'the Missing button', { timeout: 0 });",
                "neo.find",
                "not_found",
                "[info] neo.find \"the Missing button\" -> stopped: not_found",
            ),
            (
                "await neo.findAll(page, 'unsure items');",
                "neo.findAll",
                "unsure",
                "[info] neo.findAll \"unsure items\" -> stopped: unsure",
            ),
            (
                "await neo.check(page, 'always unsure');",
                "neo.check",
                "unsure",
                "[info] neo.check \"always unsure\" -> stopped: unsure",
            ),
        ] {
            let (stop_run, stop_end) = env.run_on(Some(&tab), code).await?;
            let val = returned(stop_end)?;
            assert_eq!(val["stopped"]["call"], expected_call, "{code}: {val}");
            assert_eq!(val["stopped"]["why"], expected_why, "{code}: {val}");
            let stop_logs: Vec<String> = serde_json::from_value(val["stopped"]["log"].clone())?;
            assert_eq!(stop_logs.len(), 1, "no extra warning lines: {stop_logs:?}");
            assert!(
                stop_logs[0].starts_with(expected_log),
                "expected `{expected_log}`, got `{}`",
                stop_logs[0]
            );
            env.rig.sink.flush().await?;
            let detail = env
                .rig
                .store
                .run(stop_run.id())
                .await?
                .ok_or("missing run")?;
            let stopped_op = detail
                .operations
                .iter()
                .find(|op| op.error.as_ref().is_some_and(|e| e.code == "stopped"))
                .ok_or("missing stopped op in trace")?;
            assert_eq!(stopped_op.name, expected_call);
        }
        Ok(())
    })
}

#[test]
fn legacy_aliases_support_direct_bridge_and_share_picks_with_canonical() -> Result<(), TestError> {
    on_neo_runtime(async {
        let env = JevPrelude::start(true, legacy_compat_stub()).await?;
        let snap = "- button \"Add A\" [ref=e1]\n- button \"Details\" [ref=e2]\n- button \"Add B\" [ref=e3]";
        let tab = env
            .open_tab("https://shop.example/legacy", "Legacy", None, vec![snap])
            .await?;

        let (_, bridge_end) = env
            .run_on(
                Some(&tab),
                r#"
                const pageInput = { url: 'https://shop.example/legacy', title: 'Legacy', snapshot: '- button "Add A" [ref=e1]' };
                const f = await __neo.invoke('neo.find', { page: pageInput, ask: 'Add A' });
                const fa = await __neo.invoke('neo.findAll', { page: pageInput, ask: 'Add buttons' });
                const c = await __neo.invoke('neo.check', { page: pageInput, claim: 'checkout shown' });
                let legacyErr = '';
                try { await __neo.invoke('neo.find', { page: pageInput, ask: '   ' }); }
                catch (e) { legacyErr = e.message; }
                let canonicalErr = '';
                try { await __neo.invoke('neo.jevFind', { page: pageInput, ask: '   ' }); }
                catch (e) { canonicalErr = e.message; }
                return { f: f.pick?.ref, fa: fa.picks?.length, c: c.yes, legacyErr, canonicalErr };
                "#,
            )
            .await?;
        let bridge_val = returned(bridge_end)?;
        assert_eq!(bridge_val["f"], "e1");
        assert_eq!(bridge_val["fa"], 1);
        assert_eq!(bridge_val["c"], true);
        assert!(
            bridge_val["legacyErr"]
                .as_str()
                .is_some_and(|m| m.starts_with("neo.find:")),
            "legacy bridge error names neo.find: {bridge_val}"
        );
        assert!(
            bridge_val["canonicalErr"]
                .as_str()
                .is_some_and(|m| m.starts_with("neo.jevFind:")),
            "canonical bridge error names neo.jevFind: {bridge_val}"
        );

        let (_, reuse_end) = env
            .run_on(
                Some(&tab),
                r"
                await neo.jevFind(page, 'first canonical ask', { timeout: 0 });
                await neo.find(page, 'second legacy ask', { timeout: 0 });
                ",
            )
            .await?;
        let reuse_val = returned(reuse_end)?;
        assert_eq!(reuse_val["stopped"]["call"], "neo.find");
        assert_eq!(reuse_val["stopped"]["why"], "ambiguous");
        assert!(
            reuse_val["stopped"]["next"]
                .as_str()
                .is_some_and(|n| n.contains("Already picked for \"first canonical ask\"")),
            "legacy neo.find must share picksByTab with neo.jevFind: {reuse_val}"
        );
        Ok(())
    })
}

#[test]
fn telemetry_labels_canonical_and_legacy_jev_ops_without_unknown() -> Result<(), TestError> {
    on_neo_runtime(async {
        let env = JevPrelude::start(true, legacy_compat_stub()).await?;
        let vocabulary = Vocabulary::new(
            env.dispatcher.registry().names(),
            ErrorCode::all().map(ErrorCode::as_str),
        );
        let (telemetry, probe) = Telemetry::in_memory(&TelemetryConfig::default());
        telemetry.bind_vocabulary(vocabulary.clone());

        let snap = "- button \"Add A\" [ref=e1]\n- button \"Details\" [ref=e2]\n- button \"Add B\" [ref=e3]";
        let tab = env
            .open_tab("https://shop.example/metrics", "Metrics", None, vec![snap])
            .await?;

        let (_, canonical_end) = env
            .run_on_with_telemetry(
                Some(&tab),
                r"
                await neo.jevFind(page, 'Add A', { timeout: 0 });
                await neo.jevFindAll(page, 'Add buttons');
                await neo.jevCheck(page, 'checkout shown');
                return 'ok';
                ",
                &telemetry,
            )
            .await?;
        assert_eq!(returned(canonical_end)?, json!("ok"));

        let (_, legacy_end) = env
            .run_on_with_telemetry(
                Some(&tab),
                r"
                await neo.find(page, 'Add A', { timeout: 0 });
                await neo.findAll(page, 'Add buttons');
                await neo.check(page, 'checkout shown');
                await neo.find(page, 'the Missing button', { timeout: 0 });
                ",
                &telemetry,
            )
            .await?;
        assert_eq!(returned(legacy_end)?["stopped"]["call"], "neo.find");

        let op_lines = Scrape::of(&telemetry)?.lines_of(&["neo_operations_total"]);
        for expected in [
            r#"neo_operations_total{neo_error_owner="none",neo_op_name="neo.jevFind",neo_op_outcome="ok"} 1"#,
            r#"neo_operations_total{neo_error_owner="none",neo_op_name="neo.jevFindAll",neo_op_outcome="ok"} 1"#,
            r#"neo_operations_total{neo_error_owner="none",neo_op_name="neo.jevCheck",neo_op_outcome="ok"} 1"#,
            r#"neo_operations_total{neo_error_owner="none",neo_op_name="neo.find",neo_op_outcome="ok"} 2"#,
            r#"neo_operations_total{neo_error_owner="none",neo_op_name="neo.findAll",neo_op_outcome="ok"} 1"#,
            r#"neo_operations_total{neo_error_owner="none",neo_op_name="neo.check",neo_op_outcome="ok"} 1"#,
            r#"neo_operations_total{neo_error_owner="script",neo_op_name="neo.find",neo_op_outcome="error"} 1"#,
        ] {
            assert!(
                op_lines.iter().any(|line| line == expected),
                "expected exact telemetry metric `{expected}` in {op_lines:#?}"
            );
        }
        let spans = probe.spans();
        for expected_op in [
            "neo.jevFind",
            "neo.jevFindAll",
            "neo.jevCheck",
            "neo.find",
            "neo.findAll",
            "neo.check",
        ] {
            let matched: Vec<_> = spans
                .iter()
                .filter(|span| {
                    matches!(
                        span.attributes.get("neo.op.name"),
                        Some(SpanValue::Str(name)) if name == expected_op
                    )
                })
                .collect();
            assert!(
                !matched.is_empty(),
                "expected op span with neo.op.name={expected_op} in {spans:#?}"
            );
            for span in matched {
                assert_eq!(
                    span.name, expected_op,
                    "op span for {expected_op} must not intern as unknown: {span:#?}"
                );
            }
        }
        Ok(())
    })
}
