//! One agent script, start to finish, in a QuickJS runtime of its own.

use std::future::Future;
use std::iter;
use std::pin::Pin;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll};
use std::time::{Duration, Instant as StdInstant};

use futures_util::future::BoxFuture;
use neo_trace::OperationId;
use rquickjs::context::EvalOptions;
use rquickjs::function::{Async, Func};
use rquickjs::runtime::InterruptHandler;
use rquickjs::{
    AsyncContext, AsyncRuntime, CatchResultExt, CaughtError, Ctx, Function, Object, Promise,
};
use serde::Deserialize;
use serde_json::Value;
use tokio::time;

use super::fit_result::{self, ResultBlob};
use super::install_web_globals::install_web_globals;
use super::realm_pool::{RealmLease, RealmPool};
use super::{Bridge, RunInit, RunLogs};
use crate::browser::PageRef;
use crate::builtins::PLAYWRIGHT_PRELUDE;
use crate::config::Defaults;
use crate::dispatch::{
    self, Dispatcher, ErrorCode, Observation, OpFailure, OperationError, PageFact, RunCtx,
    StopReason, TEXT_CHARS,
};

/// The bootstrap: `NeoError`, the codec, envelopes, call sites, console, timers, `__neo.run`.
const BOOTSTRAP: JsFile = JsFile {
    name: "bootstrap.js",
    source: include_str!("js/bootstrap.js"),
};
/// Evaluated after the bootstrap, in order. Each adds parameters of the agent's function through
/// `__neo.provide`: neo-playwright's prelude `page`, `context`, `browser` and `expect`,
/// and the neo prelude `neo`.
const PRELUDES: &[JsFile] = &[
    JsFile {
        name: "playwright_prelude.js",
        source: PLAYWRIGHT_PRELUDE,
    },
    JsFile {
        name: "neo_prelude.js",
        source: include_str!("js/neo_prelude.js"),
    },
];
/// The file name the agent's function compiles under. The bootstrap's call sites and the run's
/// error locations find the agent's own frames by it.
const AGENT_FILE: &str = "run";
/// Room for `{"ok":…}` around the value when the settled JSON is held to the result limit.
const SETTLED_OVERHEAD: usize = 16;
/// The bootstrap's prefix for a returned value, which the result limit applies to.
const SETTLED_OK: &str = r#"{"ok":"#;
/// The existing serde reader accepts 127 JSON levels in all; the settled envelope takes one.
/// Keep that stored-value boundary unchanged while classifying an overdeep return as the
/// script's choice, before the parser can misreport it as a bootstrap defect.
const MAX_RETURN_DEPTH: usize = 126;
/// The bridge answer a native returns if called before a run binds to its pre-warmed realm.
/// Trusted setup never calls it; the fallback keeps the promise contract if it ever did.
const UNBOUND_ENVELOPE: &str = r#"{"err":{"code":"internal_error","owner":"neo","delivery":"unknown","retryable":false,"operationId":"","timeout":false,"message":"the JavaScript runtime is not bound to a run"},"pages":[]}"#;

/// A realm that has evaluated the web globals, bootstrap and preludes but no agent code yet.
/// One run consumes it once: its natives read the run's bridge through `slot` at call time.
/// Field order drops the context before the runtime it belongs to (`JS_FreeRuntime` asserts on
/// live contexts).
pub(super) struct PrimedRealm {
    context: AsyncContext,
    runtime: AsyncRuntime,
    slot: Arc<OnceLock<Arc<Bridge>>>,
    /// The agent function's parameter list, read once after the preludes loaded so a run does
    /// not have to call back into the realm to compile its wrapper.
    parameters: String,
    /// QuickJS's measured heap allocation after priming (`malloc_size`), for pool gauges and
    /// the JS committed budget.
    heap_bytes: u64,
}

impl PrimedRealm {
    /// Measured QuickJS heap bytes held by this fresh realm.
    pub(super) fn heap_bytes(&self) -> u64 {
        self.heap_bytes
    }
}

/// One script to run. A plain data bag.
#[derive(Debug)]
pub(crate) struct Script {
    /// The body of the agent's async function, as the model wrote it.
    pub(crate) code: String,
    /// The `page` parameter's tab: the task's tab when the run service knows one, else `None`,
    /// and the run opens a tab on the first call that needs it.
    pub(crate) page: Option<PageRef>,
    /// Every tab open when the run started, as reply facts describe them, so `context.pages()`,
    /// which is synchronous in Playwright, lists each one before the script's first op. Empty
    /// when the run service could not list them.
    pub(crate) pages: Vec<PageFact>,
    /// The host observation that produced `pages`, shared with subsequent operation replies.
    pub(crate) observed: Option<Observation>,
}

/// How a script ended, and what it logged. A plain data bag with nothing JS-typed in it: the
/// runtime is gone by the time this exists.
#[derive(Debug)]
pub(crate) struct ScriptEnd {
    /// How it ended.
    pub(crate) outcome: ScriptOutcome,
    /// Its console output, within the run's limits.
    pub(crate) logs: RunLogs,
    /// The bytes a returned value was too large to carry, which its blob markers name. The run
    /// service writes them beside the trace before it answers; empty unless the value was over
    /// `Defaults::MAX_RESULT_BYTES`.
    pub(crate) blobs: Vec<ResultBlob>,
}

/// How a script ended.
#[derive(Debug)]
pub(crate) enum ScriptOutcome {
    /// It returned this value, JSON-safe and within `Defaults::MAX_RESULT_BYTES` once its
    /// largest bytes became blob markers ([`ScriptEnd::blobs`]).
    Returned(Value),
    /// A `NeoError` from one of its ops escaped: the run fails with that op's failure, exactly
    /// as the door decided it.
    OperationFailed(OpFailure),
    /// It failed by itself: it threw, did not compile, or hit a limit. The owner is named here.
    Failed(OperationError),
    /// Its run stopped (the caller left, the deadline, shutdown) before it settled. The run's
    /// stop reason says why.
    Stopped,
}

/// A JavaScript file the runtime evaluates, with the name its stack frames carry. A plain data
/// bag.
struct JsFile {
    name: &'static str,
    source: &'static str,
}

/// What the evaluation hands out of the runtime: strings only, so it can leave the `async_with`
/// future that every JS value lives in.
enum Evaluated {
    /// The bootstrap settled the run: `{"ok":…}` or `{"thrown":…}`.
    Settled(String),
    /// The agent's code did not compile; the message says where.
    Uncompiled(String),
    /// The run's promise rejected: QuickJS stopped the script (its interrupt, its heap), or a
    /// failure struck the bootstrap's own catch.
    Halted(String),
    /// QuickJS could not be set up.
    Engine(String),
    /// The script had not settled `Defaults::TEARDOWN_GRACE` after its run stopped.
    Unsettled,
}

/// The bootstrap's settled JSON.
#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Settled {
    Ok(Value),
    Thrown(Thrown),
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum Thrown {
    /// A genuine `NeoError`, by the op it came from.
    Operation {
        #[serde(rename = "operationId")]
        operation_id: OperationId,
    },
    /// Anything else the script threw.
    Error {
        name: String,
        message: String,
        stack: String,
        /// The thrown value was `null` (`message` and `name` are then empty).
        #[serde(default, rename = "thrownNull")]
        thrown_null: bool,
    },
}

/// Runs `code` in a fresh runtime and reports how it ended. It never panics on script input,
/// and it returns at most `Defaults::TEARDOWN_GRACE` after the run stops, with the runtime and
/// every JS value already freed.
///
/// The caller stops the run (`RunCtx::stop`) for the caller leaving, the deadline or shutdown;
/// this function only turns that stop into the end of the script.
///
/// Boxed as `Send` here, where the compiler can prove it: inside a spawned task it cannot see
/// through rquickjs's `for<'js>` closure state, and the run task is spawned.
#[cfg(test)]
pub(crate) fn run_script<'a>(
    run: &'a Arc<RunCtx>,
    dispatcher: &'a Arc<Dispatcher>,
    script: Script,
) -> BoxFuture<'a, ScriptEnd> {
    Box::pin(run_script_with_realm(run, dispatcher, script, None))
}

/// Runs `code` in a realm taken from the run service's pre-warmed pool; the realm is still
/// fresh to this script, only its setup was done ahead of time. If the pool cannot build one,
/// this falls back to a setup inline so the run reports the normal engine error.
pub(crate) fn run_script_with_pool<'a>(
    pool: &'a RealmPool,
    run: &'a Arc<RunCtx>,
    dispatcher: &'a Arc<Dispatcher>,
    script: Script,
) -> BoxFuture<'a, ScriptEnd> {
    Box::pin(async move {
        let mut lease = pool.lease();
        let primed = lease.as_mut().and_then(RealmLease::take_realm);
        let js_memory_bytes = pool.js_memory_bytes();
        let end = match primed {
            Some(primed) => {
                run_script_with_realm_at(run, dispatcher, script, Some(primed), js_memory_bytes)
                    .await
            }
            None => {
                // No ready realm: build one off the async worker, then run it in that fresh
                // realm. If setup itself fails, fall back to the inline path so the run reports
                // the engine error the way it always has.
                match pool.build_for_run().await {
                    Ok(primed) => {
                        run_script_with_realm_at(
                            run,
                            dispatcher,
                            script,
                            Some(primed),
                            js_memory_bytes,
                        )
                        .await
                    }
                    Err(error) => {
                        tracing::debug!(%error, "could not build a realm for a run; building inline");
                        run_script_with_realm_at(run, dispatcher, script, None, js_memory_bytes)
                            .await
                    }
                }
            }
        };
        drop(lease);
        end
    })
}

#[cfg(test)]
pub(super) async fn run_script_with_realm(
    run: &Arc<RunCtx>,
    dispatcher: &Arc<Dispatcher>,
    script: Script,
    primed: Option<PrimedRealm>,
) -> ScriptEnd {
    run_script_with_realm_at(run, dispatcher, script, primed, Defaults::JS_MEMORY_BYTES).await
}

pub(super) async fn run_script_with_realm_at(
    run: &Arc<RunCtx>,
    dispatcher: &Arc<Dispatcher>,
    script: Script,
    primed: Option<PrimedRealm>,
    js_memory_bytes: usize,
) -> ScriptEnd {
    let bridge = Arc::new(Bridge::new(Arc::clone(run), Arc::clone(dispatcher)));
    let cause = Arc::new(HaltCause::default());
    let mut blobs = Vec::new();
    let outcome = match evaluate(run, &bridge, &cause, script, primed, js_memory_bytes).await {
        Evaluated::Settled(json) => settle(&json, &bridge, &mut blobs, js_memory_bytes),
        Evaluated::Uncompiled(message) => {
            ScriptOutcome::Failed(OperationError::script(ErrorCode::SYNTAX_ERROR, message))
        }
        Evaluated::Halted(message) => halted(run, cause.get(), &message, js_memory_bytes),
        Evaluated::Engine(message) => ScriptOutcome::Failed(OperationError::neo(
            ErrorCode::INTERNAL_ERROR,
            format_args!("the JavaScript runtime failed: {message}"),
        )),
        Evaluated::Unsettled => ScriptOutcome::Stopped,
    };
    ScriptEnd {
        outcome,
        logs: bridge.take_logs(),
        blobs,
    }
}

/// Evaluates the realm setup (web globals, bootstrap, preludes) with natives that resolve the
/// run's bridge only when called, so the result is a fresh realm a later run can bind to itself.
#[cfg(test)]
pub(super) async fn build_primed_realm() -> Result<PrimedRealm, String> {
    build_primed_realm_with_heap(Defaults::JS_MEMORY_BYTES).await
}

pub(super) async fn build_primed_realm_with_heap(
    js_memory_bytes: usize,
) -> Result<PrimedRealm, String> {
    let runtime = AsyncRuntime::new().map_err(|error| error.to_string())?;
    runtime.set_memory_limit(js_memory_bytes).await;
    runtime.set_max_stack_size(Defaults::JS_STACK_BYTES).await;
    let context = AsyncContext::full(&runtime)
        .await
        .map_err(|error| error.to_string())?;
    let slot = Arc::new(OnceLock::new());
    let primed = context
        .async_with(async |ctx| {
            prime_realm(&ctx, NativeHost::Slot(Arc::clone(&slot)), js_memory_bytes)
        })
        .await;
    match primed {
        Ok(parameters) => {
            let usage = runtime.memory_usage().await;
            let heap_bytes = u64::try_from(usage.malloc_size).unwrap_or(0);
            Ok(PrimedRealm {
                context,
                runtime,
                slot,
                parameters,
                heap_bytes,
            })
        }
        Err(message) => {
            drop(context);
            drop(runtime);
            Err(message)
        }
    }
}

/// Builds a primed realm on the calling thread, driving rquickjs's setup futures itself. Realm
/// setup evaluates synchronous JavaScript, so callers run this on a blocking thread and never
/// occupy a Tokio worker during it.
pub(super) fn build_primed_realm_blocking(js_memory_bytes: usize) -> Result<PrimedRealm, String> {
    struct NoopWake;
    impl std::task::Wake for NoopWake {
        fn wake(self: Arc<Self>) {}
        fn wake_by_ref(self: &Arc<Self>) {}
    }

    let waker = std::task::Waker::from(Arc::new(NoopWake));
    let mut cx = Context::from_waker(&waker);
    let mut build = Box::pin(build_primed_realm_with_heap(js_memory_bytes));
    loop {
        match build.as_mut().poll(&mut cx) {
            Poll::Ready(result) => return result,
            Poll::Pending => std::thread::yield_now(),
        }
    }
}

/// The runtime's whole life, in the order QuickJS needs: the evaluation future, which holds
/// every JS value, ends or is dropped inside the `select!`; then the context goes, then the
/// runtime. QuickJS aborts the process if a value outlives its runtime, so nothing JS-typed may
/// escape this function.
async fn evaluate(
    run: &Arc<RunCtx>,
    bridge: &Arc<Bridge>,
    cause: &Arc<HaltCause>,
    script: Script,
    primed: Option<PrimedRealm>,
    js_memory_bytes: usize,
) -> Evaluated {
    let clock = Arc::new(SliceClock::new());
    let (context, runtime, parameters) = match primed {
        Some(PrimedRealm {
            context,
            runtime,
            slot,
            parameters,
            heap_bytes: _,
        }) => {
            if slot.set(Arc::clone(bridge)).is_err() {
                drop(context);
                drop(runtime);
                return Evaluated::Engine(
                    "the pre-warmed JavaScript runtime was already bound".to_owned(),
                );
            }
            runtime
                .set_interrupt_handler(Some(interrupt_handler(run, &clock, cause)))
                .await;
            (context, runtime, Some(parameters))
        }
        None => {
            let runtime = match AsyncRuntime::new() {
                Ok(runtime) => runtime,
                Err(error) => return Evaluated::Engine(error.to_string()),
            };
            runtime.set_memory_limit(js_memory_bytes).await;
            runtime.set_max_stack_size(Defaults::JS_STACK_BYTES).await;
            runtime
                .set_interrupt_handler(Some(interrupt_handler(run, &clock, cause)))
                .await;
            // full uses JS_NewContext, which installs QuickJS-ng's atob/btoa/DOMException.
            // rquickjs's intrinsic::All omits them; web-global regression tests pin this contract.
            let context = match AsyncContext::full(&runtime).await {
                Ok(context) => context,
                Err(error) => return Evaluated::Engine(error.to_string()),
            };
            (context, runtime, None)
        }
    };
    let frames = bridge.frame_versions_of(&script.pages);
    let init = RunInit::new(
        script.page.as_ref(),
        &script.pages,
        script.observed.as_ref(),
        &frames,
    )
    .with_jev(bridge.jev_enabled());
    #[cfg(feature = "hosted-run")]
    let init = init.with_host(run);
    let init = init.to_json();
    let code = script.code;
    let natives = Arc::clone(bridge);
    let evaluation = SliceTimed::new(
        clock,
        context.async_with(async move |ctx| match parameters {
            Some(parameters) => evaluate_primed_in(&ctx, &code, &init, &parameters).await,
            None => evaluate_in(&ctx, &natives, &code, &init, js_memory_bytes).await,
        }),
    );
    let evaluated = tokio::select! {
        biased;
        evaluated = evaluation => evaluated,
        () = unsettled_after_stop(run) => Evaluated::Unsettled,
    };
    runtime.set_interrupt_handler(None).await;
    drop(context);
    drop(runtime);
    evaluated
}

/// Inside the runtime's lock, one poll at a time: the natives, the bootstrap, the preludes, the
/// agent's function, then the bootstrap's `__neo.run` awaited to its settled JSON.
async fn evaluate_in<'js>(
    ctx: &Ctx<'js>,
    bridge: &Arc<Bridge>,
    code: &str,
    init: &str,
    js_memory_bytes: usize,
) -> Evaluated {
    let (neo_run, main) = match prepare(ctx, bridge, code, js_memory_bytes) {
        Ok(prepared) => prepared,
        Err(evaluated) => return evaluated,
    };
    run_agent(ctx, neo_run, main, init).await
}

/// The same end of the script for a realm whose setup was evaluated before the run started.
async fn evaluate_primed_in<'js>(
    ctx: &Ctx<'js>,
    code: &str,
    init: &str,
    parameters: &str,
) -> Evaluated {
    let (neo_run, main) = match prepare_agent(ctx, code, parameters) {
        Ok(prepared) => prepared,
        Err(evaluated) => return evaluated,
    };
    run_agent(ctx, neo_run, main, init).await
}

/// Calls the bootstrap's `__neo.run` and awaits its settled JSON.
async fn run_agent<'js>(
    ctx: &Ctx<'js>,
    neo_run: Function<'js>,
    main: Function<'js>,
    init: &str,
) -> Evaluated {
    let promise: Promise<'js> = match neo_run.call((main, init.to_owned())).catch(ctx) {
        Ok(promise) => promise,
        Err(caught) => return Evaluated::Halted(caught.to_string()),
    };
    match promise.into_future::<String>().await.catch(ctx) {
        Ok(json) => Evaluated::Settled(json),
        Err(caught) => Evaluated::Halted(caught.to_string()),
    }
}

/// The realm, set up: the natives and preludes, `__neo.run` and the agent's compiled function.
/// The function's parameters are the agent's API, named by the bootstrap and the preludes
/// (`__neo.parameters()`), so the API never sits on the global object.
fn prepare<'js>(
    ctx: &Ctx<'js>,
    bridge: &Arc<Bridge>,
    code: &str,
    js_memory_bytes: usize,
) -> Result<(Function<'js>, Function<'js>), Evaluated> {
    let parameters = prime_realm(ctx, NativeHost::Bound(Arc::clone(bridge)), js_memory_bytes)
        .map_err(Evaluated::Engine)?;
    prepare_agent(ctx, code, &parameters)
}

/// Evaluates the web globals, bootstrap and preludes with a realm whose natives can be bound to
/// a bridge either now (a fresh realm) or when a pre-warmed realm is handed to its run. Returns
/// the parameter list the agent function will declare.
fn prime_realm(ctx: &Ctx<'_>, host: NativeHost, js_memory_bytes: usize) -> Result<String, String> {
    install(ctx, host)
        .catch(ctx)
        .map_err(|caught| caught.to_string())?;
    install_web_globals(ctx, js_memory_bytes)
        .catch(ctx)
        .map_err(|caught| format!("web_globals.js: {caught}"))?;
    for file in iter::once(&BOOTSTRAP).chain(PRELUDES) {
        ctx.eval_with_options::<(), _>(file.source, options(file.name))
            .catch(ctx)
            .map_err(|caught| format!("{}: {caught}", file.name))?;
    }
    let neo: Object<'_> = ctx
        .globals()
        .get("__neo")
        .catch(ctx)
        .map_err(|caught| format!("bootstrap.js: {caught}"))?;
    let parameters: Function<'_> = neo
        .get("parameters")
        .catch(ctx)
        .map_err(|caught| format!("bootstrap.js: {caught}"))?;
    parameters
        .call(())
        .catch(ctx)
        .map_err(|caught| format!("bootstrap.js: {caught}"))
}

/// The agent's function and `__neo.run` from a realm whose preludes are already evaluated.
fn prepare_agent<'js>(
    ctx: &Ctx<'js>,
    code: &str,
    parameters: &str,
) -> Result<(Function<'js>, Function<'js>), Evaluated> {
    let neo: Object<'js> = ctx
        .globals()
        .get("__neo")
        .catch(ctx)
        .map_err(|caught| engine(&caught))?;
    // The inner block lets the script shadow its API parameters. Its body starts on line 3,
    // which the bootstrap's call sites and `agent_site` subtract.
    let source = format!("(async function ({parameters}) {{\n{{\n{code}\n}}\n}})");
    let main: Function<'js> = ctx
        .eval_with_options(source, options(AGENT_FILE))
        .catch(ctx)
        .map_err(|caught| Evaluated::Uncompiled(compile_error(&caught)))?;
    let neo_run: Function<'js> = neo
        .get("run")
        .catch(ctx)
        .map_err(|caught| engine(&caught))?;
    Ok((neo_run, main))
}

/// Where a native's `Arc<Bridge>` comes from: a fresh realm's directly owned bridge, or the slot
/// a pre-warmed realm binds to its run before the agent's code compiles.
#[derive(Clone)]
enum NativeHost {
    Bound(Arc<Bridge>),
    Slot(Arc<OnceLock<Arc<Bridge>>>),
}

impl NativeHost {
    fn bridge(&self) -> Option<Arc<Bridge>> {
        match self {
            Self::Bound(bridge) => Some(Arc::clone(bridge)),
            Self::Slot(slot) => slot.get().map(Arc::clone),
        }
    }
}

/// The only natives on the global object (runtime/tests.rs pins the realm's additions). Each
/// closure owns an owned string or a slot/bridge handle, never a JS value, so nothing JS-typed
/// is held across an await or outlives the runtime.
fn install(ctx: &Ctx<'_>, host: NativeHost) -> rquickjs::Result<()> {
    let globals = ctx.globals();
    let invoke = {
        let host = host.clone();
        move |name: String, input: String, site: String| {
            // rquickjs calls this closure at the script's call and spawns the future it returns,
            // which first runs when the realm next yields to Rust. So the door admits the call
            // here: a script that settles before it yields again, as one that never awaits an op
            // does, would otherwise leave that op with no id and no record.
            let bridge = host.bridge();
            let pending = bridge
                .as_ref()
                .map(|bridge| bridge.submit(name, &input, &site));
            async move {
                match (bridge, pending) {
                    (Some(bridge), Some(pending)) => bridge.answer(pending).await,
                    _ => UNBOUND_ENVELOPE.to_owned(),
                }
            }
        }
    };
    globals.set("__neo_invoke", Func::from(Async(invoke)))?;
    let log = {
        let host = host.clone();
        move |level: String, text: String| {
            if let Some(bridge) = host.bridge() {
                bridge.log(&level, text);
            }
        }
    };
    globals.set("__neo_log", Func::from(log))?;
    let sleep = {
        let host = host;
        move |ms: f64| {
            let host = host.clone();
            async move {
                if let Some(bridge) = host.bridge() {
                    bridge.sleep(ms).await;
                }
            }
        }
    };
    globals.set("__neo_sleep", Func::from(Async(sleep)))?;
    Ok(())
}

/// Global code in strict mode, named `file` in stack frames. Strict here, not by directive: the
/// repo's formatter treats the `.js` files as modules and strips their `"use strict"`.
fn options(file: &str) -> EvalOptions {
    let mut options = EvalOptions::default();
    options.global = true;
    options.strict = true;
    options.filename = Some(file.to_owned());
    options
}

fn engine(caught: &CaughtError<'_>) -> Evaluated {
    Evaluated::Engine(caught.to_string())
}

/// `SyntaxError: unexpected token in expression: ')' (run:3:12)`.
fn compile_error(caught: &CaughtError<'_>) -> String {
    match caught {
        CaughtError::Exception(exception) => {
            let name: String = exception
                .as_object()
                .get("name")
                .unwrap_or_else(|_| "SyntaxError".to_owned());
            let message = exception.message().unwrap_or_default();
            let site = exception.stack().as_deref().and_then(agent_site);
            located(&format!("{name}: {message}"), site.as_deref())
        }
        CaughtError::Error(_) | CaughtError::Value(_) => caught.to_string(),
    }
}

/// Resolves `TEARDOWN_GRACE` after the run stops. The interrupt handler ends running JS at once
/// and a stopped op answers at once, so only a script awaiting a promise that never settles
/// gets here; dropping its evaluation ends it.
async fn unsettled_after_stop(run: &RunCtx) {
    run.cancel_token().cancelled().await;
    time::sleep(Defaults::TEARDOWN_GRACE).await;
}

/// The one interrupt handler. QuickJS calls it every few thousand instructions from inside its
/// own C stack, so it must not panic, and it reads only a clock, atomics and a token.
fn interrupt_handler(
    run: &Arc<RunCtx>,
    clock: &Arc<SliceClock>,
    cause: &Arc<HaltCause>,
) -> InterruptHandler {
    let run = Arc::clone(run);
    let clock = Arc::clone(clock);
    let cause = Arc::clone(cause);
    let deadline = run.deadline().into_std();
    Box::new(move || {
        // The timer that stops a run at its deadline cannot fire while every worker runs JS, so
        // the handler watches the clock too. Whoever notices first stops the run, with the same
        // reason either way.
        if StdInstant::now() >= deadline {
            run.stop(StopReason::Deadline);
        }
        if run.cancel_token().is_cancelled() {
            cause.record(Halt::RunStopped);
            return true;
        }
        if clock.slice() > Defaults::JS_SLICE_BUDGET {
            cause.record(Halt::LongTask);
            return true;
        }
        false
    })
}

/// The script's settled JSON as its outcome. A returned value over the limit keeps its largest
/// bytes in `blobs` and returns markers for them; a thrown error's text is not held to the limit,
/// since it parses into three strings, clipped below. The realm's heap bounds `json`.
fn settle(
    json: &str,
    bridge: &Bridge,
    blobs: &mut Vec<ResultBlob>,
    js_memory_bytes: usize,
) -> ScriptOutcome {
    if json.starts_with(SETTLED_OK) {
        let levels = neo_trace::json_value_depth(json).saturating_sub(1);
        if levels > MAX_RETURN_DEPTH {
            return ScriptOutcome::Failed(OperationError::script(
                ErrorCode::RESULT_TOO_LARGE,
                format_args!(
                    "the returned value is nested {levels} levels deep; a run returns at most {MAX_RETURN_DEPTH}: return a summary, or return it as text with JSON.stringify"
                ),
            ));
        }
    }
    let over =
        json.starts_with(SETTLED_OK) && json.len() > Defaults::MAX_RESULT_BYTES + SETTLED_OVERHEAD;
    match serde_json::from_str::<Settled>(json) {
        Ok(Settled::Ok(mut value)) if over => {
            match fit_result::fit_result(&mut value, Defaults::MAX_RESULT_BYTES) {
                Ok(kept) => {
                    *blobs = kept;
                    ScriptOutcome::Returned(value)
                }
                Err(size) => {
                    let advice = "Bytes (a Buffer) over the limit come back as blobs the host reads, so return large text as Buffer.from(text)";
                    #[cfg(feature = "hosted-run")]
                    let advice = if bridge.offers_host_method("neo.readOutput") {
                        "For large text in a non-sensitive run, return Buffer.from(text). In the next run, use the returned outputId and part with await neo.readOutput({ outputId, part, encoding: 'text' }) and follow nextOffset."
                    } else {
                        advice
                    };
                    ScriptOutcome::Failed(OperationError::script(
                        ErrorCode::RESULT_TOO_LARGE,
                        format_args!(
                            "the script returned {size} bytes of JSON; a run returns at most {} KiB, so return \
                             less (a summary, or the fields you need). {advice}",
                            Defaults::MAX_RESULT_BYTES / 1024
                        ),
                    ))
                }
            }
        }
        Ok(Settled::Ok(value)) => ScriptOutcome::Returned(value),
        Ok(Settled::Thrown(Thrown::Operation { operation_id })) => {
            match bridge.failure(operation_id) {
                Some(failure) => ScriptOutcome::OperationFailed(failure),
                None => ScriptOutcome::Failed(OperationError::neo(
                    ErrorCode::INTERNAL_ERROR,
                    format_args!(
                        "the script threw the error of operation {operation_id}, which this run has no record of"
                    ),
                )),
            }
        }
        Ok(Settled::Thrown(Thrown::Error {
            name,
            message,
            stack,
            thrown_null,
        })) => ScriptOutcome::Failed(thrown_error(
            name,
            message,
            &stack,
            thrown_null,
            js_memory_bytes,
        )),
        Err(error) => ScriptOutcome::Failed(OperationError::neo(
            ErrorCode::INTERNAL_ERROR,
            format_args!("the bootstrap settled the run with JSON Neo cannot read: {error}"),
        )),
    }
}

/// What the script threw, as the run's error, its name and message each cut to [`TEXT_CHARS`],
/// unless it is QuickJS's report of a full heap ([`is_out_of_memory`]).
fn thrown_error(
    name: String,
    message: String,
    stack: &str,
    thrown_null: bool,
    js_memory_bytes: usize,
) -> OperationError {
    if is_out_of_memory(&name, &message, thrown_null) {
        return out_of_memory(js_memory_bytes);
    }
    let (name, message) = (
        dispatch::clip(name, TEXT_CHARS),
        dispatch::clip(message, TEXT_CHARS),
    );
    let site = agent_site(stack);
    let text = if name.is_empty() {
        message
    } else {
        format!("{name}: {message}")
    };
    OperationError::script(ErrorCode::SCRIPT_ERROR, located(&text, site.as_deref()))
}

fn halted(
    run: &RunCtx,
    cause: Option<Halt>,
    message: &str,
    js_memory_bytes: usize,
) -> ScriptOutcome {
    match cause {
        Some(Halt::LongTask) => ScriptOutcome::Failed(OperationError::script(
            ErrorCode::LONG_TASK,
            format_args!(
                "the script ran JavaScript for {} s without awaiting; split the work, or await \
                 between its parts",
                Defaults::JS_SLICE_BUDGET.as_secs()
            ),
        )),
        Some(Halt::RunStopped) => ScriptOutcome::Stopped,
        None if run.stop_reason().is_some() => ScriptOutcome::Stopped,
        None if message.contains("out of memory") => {
            ScriptOutcome::Failed(out_of_memory(js_memory_bytes))
        }
        None => ScriptOutcome::Failed(OperationError::neo(
            ErrorCode::INTERNAL_ERROR,
            format_args!("the script stopped unexpectedly: {message}"),
        )),
    }
}

/// Whether a thrown value is the engine's report that the run's heap reached its limit.
///
/// The rule: QuickJS reports an allocation past `set_memory_limit` as an exception, which is all
/// rquickjs commits to (its `big_int_oom_is_reported`); what that exception is, neither promises.
/// QuickJS-ng 0.15.1 throws an `InternalError` whose message begins `out of memory` (also `out
/// of memory in regexp execution`), or `null` when the heap is too full to build that error. Both
/// forms are pinned by tests that drive the real runtime past its limit
/// (`runtime/tests.rs`, `a_full_heap_*`), so an engine that reports otherwise fails there, not
/// silently here.
///
/// Its one limit: the realm cannot vouch which allocation failed, so a script that itself throws
/// `null`, or builds an `InternalError` with that message, is reported as out of memory too.
fn is_out_of_memory(name: &str, message: &str, thrown_null: bool) -> bool {
    thrown_null || (name == "InternalError" && message.starts_with("out of memory"))
}

/// Neo's error for a run whose heap reached its limit (lead's decision, 2026-11-12): the limit is
/// Neo's, and what fills it is most often what a page hands the script (a snapshot's tree, a
/// page's text), not the script's own code.
fn out_of_memory(js_memory_bytes: usize) -> OperationError {
    OperationError::neo(
        ErrorCode::OUT_OF_MEMORY,
        format_args!(
            "the script ran out of its {} MiB memory limit",
            js_memory_bytes / (1024 * 1024)
        ),
    )
}

fn located(text: &str, site: Option<&str>) -> String {
    match site {
        Some(site) => format!("{text} ({site})"),
        None => text.to_owned(),
    }
}

/// The first `run:LINE:COL` frame in a stack, as a line of the agent's own code: the compiled
/// source has two lines of wrapper before the body.
fn agent_site(stack: &str) -> Option<String> {
    let mut rest = stack;
    while let Some(at) = rest.find("run:") {
        let (before, after) = rest.split_at(at);
        rest = after.get("run:".len()..).unwrap_or_default();
        if !(before.is_empty() || before.ends_with(' ') || before.ends_with('(')) {
            continue;
        }
        let mut numbers = rest.split(|char: char| !char.is_ascii_digit());
        let line: u32 = match numbers.next().map(str::parse) {
            Some(Ok(line)) => line,
            _ => continue,
        };
        let column = numbers.next().and_then(|column| column.parse::<u32>().ok());
        let line = line.saturating_sub(2).max(1);
        return Some(match column {
            Some(column) => format!("run:{line}:{column}"),
            None => format!("run:{line}"),
        });
    }
    None
}

/// Stamps the start of every poll of the evaluation, so the interrupt handler can stop one
/// synchronous stretch of JS that runs past `Defaults::JS_SLICE_BUDGET`. Without it a
/// `for(;;){}` holds a tokio worker until the run's deadline (up to 900 s), and with no limit on
/// concurrent runs a handful of them stall the server, health checks included. Every JS
/// instruction runs inside one of these polls, so the time since the stamp bounds the slice.
struct SliceTimed<F> {
    inner: Pin<Box<F>>,
    clock: Arc<SliceClock>,
}

impl<F: Future> SliceTimed<F> {
    fn new(clock: Arc<SliceClock>, inner: F) -> Self {
        Self {
            inner: Box::pin(inner),
            clock,
        }
    }
}

impl<F: Future> Future for SliceTimed<F> {
    type Output = F::Output;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<F::Output> {
        self.clock.stamp();
        self.inner.as_mut().poll(cx)
    }
}

/// When the current poll of the evaluation began, as nanoseconds since the runtime was made.
struct SliceClock {
    origin: StdInstant,
    started: AtomicU64,
}

impl SliceClock {
    fn new() -> Self {
        Self {
            origin: StdInstant::now(),
            started: AtomicU64::new(0),
        }
    }

    fn stamp(&self) {
        let nanos = u64::try_from(self.origin.elapsed().as_nanos()).unwrap_or(u64::MAX);
        self.started.store(nanos, Ordering::Relaxed);
    }

    /// How long the current poll has run.
    fn slice(&self) -> Duration {
        self.origin
            .elapsed()
            .saturating_sub(Duration::from_nanos(self.started.load(Ordering::Relaxed)))
    }
}

/// Which check stopped the script.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Halt {
    /// The run stopped: its reason is on the `RunCtx`.
    RunStopped,
    /// One slice of JS ran past the budget.
    LongTask,
}

/// The first `Halt` the interrupt handler returned, read once after the evaluation. An atomic
/// because QuickJS calls the handler from whichever worker polls the run.
#[derive(Default)]
struct HaltCause(AtomicU8);

impl HaltCause {
    const NONE: u8 = 0;
    const RUN_STOPPED: u8 = 1;
    const LONG_TASK: u8 = 2;

    fn record(&self, halt: Halt) {
        let code = match halt {
            Halt::RunStopped => Self::RUN_STOPPED,
            Halt::LongTask => Self::LONG_TASK,
        };
        // The first cause wins: the handler keeps returning true until the script unwinds.
        let _ = self
            .0
            .compare_exchange(Self::NONE, code, Ordering::Relaxed, Ordering::Relaxed);
    }

    fn get(&self) -> Option<Halt> {
        match self.0.load(Ordering::Relaxed) {
            Self::RUN_STOPPED => Some(Halt::RunStopped),
            Self::LONG_TASK => Some(Halt::LongTask),
            _ => None,
        }
    }
}
