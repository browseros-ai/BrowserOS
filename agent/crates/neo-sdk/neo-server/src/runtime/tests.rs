//! The runtime end to end: a real QuickJS realm, the bridge and the real dispatcher on the fake
//! browser, with the trace store read back. Each test drives one script through `run_script`
//! and asserts what the run service reads from it.

mod jev_prelude;

use std::collections::BTreeSet;
use std::future::{self, Future};
use std::sync::Arc;
use std::time::Duration;

use neo_trace::{Delivery, Effect, ErrorOwner, OperationId, Outcome};
use rquickjs::function::{Async, Func};
use rquickjs::{AsyncContext, AsyncRuntime, Context, Promise, Runtime};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::time::{self, Instant};

use super::install_web_globals::install_web_globals;
use super::{
    LogLevel, LogLine, RealmPool, Script, ScriptEnd, ScriptOutcome, run_script,
    run_script_with_pool,
};
use crate::config::Defaults;
use crate::dispatch::{
    CallSite, Dispatcher, ErrorCode, LeafError, Lifetime, Method, MethodSpec, Observation,
    Observer, OpCtx, OperationError, PageFact, PageTarget, RegistryBuilder, RunCtx, StopReason,
};
use crate::test_rig::{TestError, TestRig, on_neo_runtime, within};

/// Far longer than any test here takes, so only the tests about the deadline meet it.
const BUDGET: Duration = Duration::from_mins(1);

async fn run_code(rig: &TestRig, run: &Arc<RunCtx>, code: &str) -> ScriptEnd {
    let script = Script {
        code: code.to_owned(),
        page: None,
        pages: Vec::new(),
        observed: None,
    };
    run_script(run, &rig.dispatcher, script).await
}

async fn script(rig: &TestRig, code: &str) -> Result<ScriptEnd, TestError> {
    let (run, _guard) = rig.run(BUDGET, None)?;
    Ok(run_code(rig, &run, code).await)
}

fn returned(end: ScriptEnd) -> Result<Value, TestError> {
    match end.outcome {
        ScriptOutcome::Returned(value) => Ok(value),
        other => Err(format!("expected a returned value, got {other:?}").into()),
    }
}

fn failed(end: ScriptEnd) -> Result<OperationError, TestError> {
    match end.outcome {
        ScriptOutcome::Failed(error) => Ok(error),
        other => Err(format!("expected the script to fail, got {other:?}").into()),
    }
}

/// The globals of a realm with nothing of Neo's in it.
async fn quickjs_globals() -> Result<BTreeSet<String>, TestError> {
    let runtime = AsyncRuntime::new()?;
    let context = AsyncContext::full(&runtime).await?;
    let names: Result<Vec<String>, String> = context
        .async_with(async |ctx| {
            ctx.eval("Object.getOwnPropertyNames(globalThis)")
                .map_err(|error| error.to_string())
        })
        .await;
    Ok(names?.into_iter().collect())
}

#[test]
fn a_fresh_realm_adds_only_the_bridge_bootstrap_and_web_interfaces() -> Result<(), TestError> {
    on_neo_runtime(async {
        let quickjs = quickjs_globals().await?;
        let rig = TestRig::new().await?;
        let names =
            returned(script(&rig, "return Object.getOwnPropertyNames(globalThis);").await?)?;
        let agent: BTreeSet<String> = serde_json::from_value(names)?;
        let added: BTreeSet<&str> = agent
            .iter()
            .map(String::as_str)
            .filter(|name| !quickjs.contains(*name))
            .collect();
        assert_eq!(
            added,
            BTreeSet::from([
                "__neo",
                "__neo_invoke",
                "__neo_log",
                "__neo_sleep",
                "URL",
                "URLSearchParams",
                "AbortController",
                "AbortSignal"
            ]),
            "the agent's API arrives as parameters, so no second native door into Rust appears"
        );
        assert!(
            quickjs.is_subset(&agent),
            "QuickJS's own globals are untouched"
        );
        Ok(())
    })
}

#[test]
fn a_neo_error_carries_its_operations_fields() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let (run, _guard) = rig.run(BUDGET, None)?;
        let code = r#"
            try {
              await __neo.invoke("test.fail", {});
            } catch (e) {
              return { name: e.name, neo: e instanceof NeoError, timeout: e instanceof TimeoutError,
                       code: e.code, owner: e.owner, delivery: e.delivery, retryable: e.retryable,
                       operationId: e.operationId, message: e.message };
            }"#;
        let error = returned(run_code(&rig, &run, code).await)?;
        assert_eq!(
            error,
            json!({
                "name": "NeoError", "neo": true, "timeout": false, "code": "cdp_error",
                "owner": "website", "delivery": "not_sent", "retryable": true,
                "operationId": format!("{}.1", run.id()), "message": "the page said no",
            }),
            "the script sees the owner, delivery and op id the trace records"
        );
        Ok(())
    })
}

#[test]
fn a_timed_out_operation_throws_a_timeout_error() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let code = r#"
            try {
              await __neo.invoke("test.slowAnswer", {});
            } catch (e) {
              return [e.name, e instanceof TimeoutError, e instanceof NeoError, e.code];
            }"#;
        assert_eq!(
            returned(script(&rig, code).await?)?,
            json!(["TimeoutError", true, true, "cdp_timeout"]),
            "Playwright's catch (e instanceof TimeoutError) keeps working, and it is still a NeoError"
        );
        Ok(())
    })
}

#[test]
fn an_uncaught_neo_error_fails_the_run_with_its_operations_failure() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let (run, _guard) = rig.run(BUDGET, None)?;
        let end = run_code(&rig, &run, r#"await __neo.invoke("test.fail", {});"#).await;
        let ScriptOutcome::OperationFailed(failure) = end.outcome else {
            return Err(format!("expected the op's failure, got {:?}", end.outcome).into());
        };
        assert_eq!(
            (failure.error.owner(), failure.error.code()),
            (ErrorOwner::Website, ErrorCode::CDP_ERROR),
            "the run keeps its op's owner instead of blaming the script"
        );
        assert_eq!(failure.operation.run, run.id());
        assert_eq!(failure.delivery, Delivery::NotSent);
        Ok(())
    })
}

#[test]
fn a_script_cannot_pass_its_own_error_off_as_an_operations() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let forged = r#"throw new NeoError({ code: "internal_error", owner: "neo",
            delivery: "done", retryable: false, operationId: "x", message: "forged" });"#;
        let error = failed(script(&rig, forged).await?)?;
        assert_eq!(
            (error.owner(), error.code()),
            (ErrorOwner::Script, ErrorCode::SCRIPT_ERROR),
            "a NeoError the script built is the script's own throw: {error}"
        );

        let edited = r#"
            try { await __neo.invoke("test.fail", {}); }
            catch (e) { e.owner = "neo"; e.code = "internal_error"; throw e; }"#;
        let end = script(&rig, edited).await?;
        let ScriptOutcome::OperationFailed(failure) = end.outcome else {
            return Err(format!("expected the op's failure, got {:?}", end.outcome).into());
        };
        assert_eq!(
            failure.error.owner(),
            ErrorOwner::Website,
            "the run reports what the door decided, not the fields the script edited"
        );
        Ok(())
    })
}

/// Waits out one timer, which yields to Rust: `await null` would resume before the door had
/// answered anything the script sent, since the realm's natives run only once its jobs drain.
const YIELD_TO_RUST: &str = "await new Promise((resolve) => setTimeout(resolve, 0));";

/// The refusal brand `__neo.refuse('page.route', 'method_unavailable', 'page.route: x')` sends.
fn route_refusal() -> Value {
    json!({ "$neo": "refused", "code": "method_unavailable", "reason": "page.route: x" })
}

/// FR/RC C1–C4. A Playwright method Neo does not serve is refused by the door, as a call of its
/// own: thrown uncaught, the refusal fails the run with the failure the door decided, code and op
/// included, never as a `script_error`. The door recorded it under the API the script called.
#[test]
fn an_uncaught_refusal_fails_the_run_with_its_code_and_op() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let (run, _guard) = rig.run(BUDGET, None)?;
        let code = format!(
            "{YIELD_TO_RUST}\nthrow __neo.refuse('page.route', 'method_unavailable', 'page.route: x');"
        );
        let end = run_code(&rig, &run, &code).await;
        let ScriptOutcome::OperationFailed(failure) = end.outcome else {
            return Err(format!("expected the refusal's failure, got {:?}", end.outcome).into());
        };
        assert_eq!(
            (
                failure.error.owner(),
                failure.error.code(),
                failure.error.message()
            ),
            (
                ErrorOwner::Script,
                ErrorCode::METHOD_UNAVAILABLE,
                "page.route: x"
            ),
            "the run keeps the code the prelude refused with"
        );
        assert_eq!(
            (failure.delivery, failure.retryable, failure.operation.run),
            (Delivery::NotSent, true, run.id()),
            "a refusal sends nothing, so it is safe to repeat, and it is this run's op"
        );
        rig.sink.flush().await?;
        let row = rig
            .store
            .operation(failure.operation)
            .await?
            .ok_or("the refusal is on the record")?;
        assert_eq!(
            row.name, "page.route",
            "recorded under the API the script called"
        );
        assert_eq!(
            (row.outcome, row.delivery, row.args),
            (
                Some(Outcome::Error),
                Some(Delivery::NotSent),
                Some(route_refusal())
            ),
            "a refused try, with the brand as its input"
        );
        Ok(())
    })
}

/// FR/RC C3. A refusal thrown as the script's first statement escapes before its door call has
/// even run, so the run waits for the door's answer before it settles.
#[test]
fn a_refusal_thrown_before_any_await_settles_as_its_op() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let (run, _guard) = rig.run(BUDGET, None)?;
        let code = "throw __neo.refuse('page.route', 'method_unavailable', 'page.route: x');";
        let end = run_code(&rig, &run, code).await;
        let ScriptOutcome::OperationFailed(failure) = end.outcome else {
            return Err(format!("expected the refusal's failure, got {:?}", end.outcome).into());
        };
        assert_eq!(
            (failure.operation, failure.error.code()),
            (
                OperationId {
                    run: run.id(),
                    seq: 1
                },
                ErrorCode::METHOD_UNAVAILABLE
            ),
            "the run's first op, though the script threw it before it ever yielded to Rust"
        );
        Ok(())
    })
}

/// FR/RC C2. A refusal the script catches is still a try the trace counts, answered and on the
/// record by the time a run that returns has settled.
#[test]
fn a_caught_refusal_is_on_the_record_and_never_left_running() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let (run, _guard) = rig.run(BUDGET, None)?;
        let code = format!(
            "{YIELD_TO_RUST}
            try {{
              throw __neo.refuse('page.route', 'method_unavailable', 'page.route: x');
            }} catch {{}}
            return 1;"
        );
        assert_eq!(returned(run_code(&rig, &run, &code).await)?, json!(1));
        run.stop(StopReason::ScriptReturned);
        let mut ops = run.close_ops();
        within(Duration::from_secs(5), async {
            while ops.join_next().await.is_some() {}
        })
        .await?;
        assert!(
            run.report().not_awaited.is_empty(),
            "the door answered the refusal before the run settled: {:?}",
            run.report().not_awaited
        );
        rig.sink.flush().await?;
        let row = rig
            .store
            .operation(OperationId {
                run: run.id(),
                seq: 1,
            })
            .await?
            .ok_or("the caught refusal is on the record")?;
        assert_eq!(
            (row.name.as_str(), row.outcome, row.delivery),
            ("page.route", Some(Outcome::Error), Some(Delivery::NotSent))
        );
        Ok(())
    })
}

/// FR/RC C2. A run that ends on a throw of the script's own waits on no refusal but the one it
/// throws, so a caught refusal is on the record only because the door admits each call at the
/// call. Raised after the script's first yield, its door call would otherwise never run.
#[test]
fn a_caught_refusal_is_on_the_record_when_the_script_then_throws() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let (run, _guard) = rig.run(BUDGET, None)?;
        let code = format!(
            "{YIELD_TO_RUST}
            try {{
              throw __neo.refuse('page.route', 'method_unavailable', 'page.route: x');
            }} catch {{}}
            throw new Error('after the refusal');"
        );
        let error = failed(run_code(&rig, &run, &code).await)?;
        assert_eq!(
            (error.owner(), error.code()),
            (ErrorOwner::Script, ErrorCode::SCRIPT_ERROR),
            "the run fails with the script's own throw: {error}"
        );
        rig.sink.flush().await?;
        let row = rig
            .store
            .operation(OperationId {
                run: run.id(),
                seq: 1,
            })
            .await?
            .ok_or("the caught refusal is on the record")?;
        assert_eq!(
            (row.name.as_str(), row.outcome, row.delivery),
            ("page.route", Some(Outcome::Error), Some(Delivery::NotSent))
        );
        Ok(())
    })
}

/// FR/RC C2. A caught refusal the script returns as its value is serialized only once the door
/// answered it, so the agent reads the op that links it to its trace row, though the script never
/// yielded to Rust.
#[test]
fn a_caught_refusal_returned_as_the_value_carries_its_operation_id() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let (run, _guard) = rig.run(BUDGET, None)?;
        let code = "try {
              throw __neo.refuse('page.route', 'method_unavailable', 'page.route: x');
            } catch (e) {
              return e;
            }";
        let value = returned(run_code(&rig, &run, code).await)?;
        assert_eq!(
            (value.get("code"), value.get("operationId")),
            (
                Some(&json!("method_unavailable")),
                Some(&json!(format!("{}.1", run.id())))
            ),
            "the returned refusal names its op: {value}"
        );
        Ok(())
    })
}

/// FR/RC C1. The door is the source of truth for a refusal's fields: once the script has yielded
/// to Rust, the error it holds carries the op the door recorded and the code the door decided,
/// even where the prelude named a code a refusal may not claim. Its message stays the realm's own
/// text.
#[test]
fn a_refusal_takes_its_fields_from_the_door() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let (run, _guard) = rig.run(BUDGET, None)?;
        let code = format!(
            "const refused = __neo.refuse('page.route', 'method_unavailable', 'page.route: x');
            const spoofed = __neo.refuse('page.route', 'browser_disconnected', 'page.route: y');
            {YIELD_TO_RUST}
            const fields = (e) => ({{ name: e.name, neo: e instanceof NeoError, code: e.code,
              owner: e.owner, delivery: e.delivery, retryable: e.retryable,
              operationId: e.operationId, message: e.message }});
            return {{ refused: fields(refused), spoofed: fields(spoofed) }};"
        );
        let fields = returned(run_code(&rig, &run, &code).await)?;
        let expected = |seq: u32, code: &str, message: &str| {
            json!({
                "name": "NeoError", "neo": true, "code": code, "owner": "script",
                "delivery": "not_sent", "retryable": true,
                "operationId": format!("{}.{seq}", run.id()), "message": message,
            })
        };
        assert_eq!(
            fields,
            json!({
                "refused": expected(1, "method_unavailable", "page.route: x"),
                "spoofed": expected(2, "invalid_input", "page.route: y"),
            }),
            "each error names its op, and carries the code the door gave it"
        );
        Ok(())
    })
}

/// FR/RC C5. A provider may build its parameter asynchronously, as the Playwright prelude's `page`
/// reads its frame tree through an op before the agent's first statement. One that rejects fails
/// the run like any throw. `__neo.run` is what `run_script` calls with the agent's function.
#[test]
fn a_provider_may_return_a_promise() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let code = r#"
            const init = '{"page":null,"pages":[]}';
            __neo.provide('frames', async () =>
              (await __neo.invoke('test.echo', { frames: ['main'] })).frames);
            const built = JSON.parse(
              await __neo.run(async (...args) => ({ frames: args[args.length - 1] }), init));
            __neo.provide('broken', async () => { throw new Error('the page could not be read'); });
            const broken = JSON.parse(await __neo.run(async () => 'ran', init));
            return { built, broken: [broken.thrown?.kind, broken.thrown?.message] };"#;
        assert_eq!(
            returned(script(&rig, code).await?)?,
            json!({
                "built": { "ok": { "frames": ["main"] } },
                "broken": ["error", "the page could not be read"],
            }),
            "the agent's function gets what the promise resolved to, and never runs past a rejection"
        );
        Ok(())
    })
}

/// FR/RC C1. A reply listener that throws on a refusal's answer leaves the realm without the door's
/// fields, so the refusal settles as the script's own throw: never a false op claim, and never Neo's
/// internal error. The door still recorded the try.
#[test]
fn a_refusal_whose_reply_listener_throws_settles_as_a_script_error() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let (run, _guard) = rig.run(BUDGET, None)?;
        let code = r"
            __neo.onReply(() => { throw new Error('a reply listener broke'); });
            throw __neo.refuse('page.route', 'method_unavailable', 'page.route: x');";
        let error = failed(run_code(&rig, &run, code).await)?;
        assert_eq!(
            (error.owner(), error.code()),
            (ErrorOwner::Script, ErrorCode::SCRIPT_ERROR),
            "{error}"
        );
        assert!(
            error.message().starts_with("NeoError: page.route: x"),
            "the refusal the script threw, as its own error: {error}"
        );
        rig.sink.flush().await?;
        let row = rig
            .store
            .operation(OperationId {
                run: run.id(),
                seq: 1,
            })
            .await?
            .ok_or("the refusal is on the record")?;
        assert_eq!(row.name, "page.route");
        Ok(())
    })
}

#[test]
fn a_thrown_error_is_a_script_error_at_its_line() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let error = failed(script(&rig, "const value = 1;\nnull.missing;").await?)?;
        assert_eq!(error.code(), ErrorCode::SCRIPT_ERROR);
        assert!(
            error.message().starts_with("TypeError: ") && error.message().contains("(run:2:"),
            "the error names its kind and the script's own line: {error}"
        );

        let thrown = failed(script(&rig, r#"throw "plain text";"#).await?)?;
        assert_eq!(
            thrown.message(),
            "plain text",
            "a thrown non-error is its own text"
        );
        Ok(())
    })
}

#[test]
fn scripts_can_shadow_their_api_parameters() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        for code in [
            "const page = 1; return page;",
            "let context = 1; return context;",
            "function neo() { return 1; } return neo();",
        ] {
            assert_eq!(returned(script(&rig, code).await?)?, json!(1), "{code}");
        }
        Ok(())
    })
}

#[test]
fn code_that_does_not_compile_is_a_syntax_error() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let error = failed(script(&rig, "const page = 1;\nconst ok = 1;\nreturn (;").await?)?;
        assert_eq!(
            (error.owner(), error.code()),
            (ErrorOwner::Script, ErrorCode::SYNTAX_ERROR)
        );
        assert!(
            error.message().starts_with("SyntaxError: ") && error.message().contains("run:3:"),
            "it says where, counting from the script's first line: {error}"
        );
        Ok(())
    })
}

/// The runtime owns source coordinates; the trace must keep them through the bridge and
/// the lazy page's delayed start, while the internal page open has no script frame to borrow.
#[test]
fn script_call_sites_survive_on_the_operation_record() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let (run, _guard) = rig.run(BUDGET, None)?;
        let code = "\nawait __neo.invoke('test.title', { page });\n\nawait __neo.invoke('test.echo', {});\nawait page.title().catch(() => {});\nreturn 1;";
        assert_eq!(returned(run_code(&rig, &run, code).await)?, json!(1));
        rig.sink.flush().await?;
        let detail = rig.store.run(run.id()).await?.ok_or("recorded run")?;
        for (name, line) in [("test.title", 2), ("test.echo", 4), ("page.title", 5)] {
            let op = detail
                .operations
                .iter()
                .find(|op| op.name == name)
                .ok_or("script operation")?;
            let site = op.site.ok_or("script call site")?;
            assert_eq!(site.line, line, "{name}");
            assert!(site.column > 0, "{name} has a 1-based column");
        }
        let internal = detail
            .operations
            .iter()
            .find(|op| op.name == "context.newPage")
            .ok_or("lazy page open")?;
        assert_eq!(
            internal.site, None,
            "internal work must not borrow a script call site"
        );
        Ok(())
    })
}

#[test]
fn an_operation_left_running_names_the_line_that_started_it() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let (run, _guard) = rig.run(BUDGET, None)?;
        let end = run_code(&rig, &run, "\n__neo.invoke(\"test.hang\", {});\nreturn 1;").await;
        assert_eq!(returned(end)?, json!(1));
        run.stop(StopReason::ScriptReturned);
        let mut ops = run.close_ops();
        within(Duration::from_secs(5), async {
            while ops.join_next().await.is_some() {}
        })
        .await?;
        let report = run.report();
        let line = report.not_awaited.first().ok_or("the hang was cut short")?;
        assert_eq!(line.name, "test.hang");
        assert_eq!(
            line.site.map(|site| site.line),
            Some(2),
            "the bootstrap reads the call site from the agent's own frame"
        );
        assert!(
            matches!(line.site, Some(CallSite { column, .. }) if column > 0),
            "with its column"
        );
        Ok(())
    })
}

/// An op reaches the door at the script's call, wherever the script is: one it calls after its
/// first yield to Rust and never awaits is on the record too, cut as not awaited once the script
/// returns. A call that waited for the realm to yield again would never reach the door from a
/// script that returns first.
#[test]
fn an_operation_left_running_after_an_await_is_still_cut_as_not_awaited() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let (run, _guard) = rig.run(BUDGET, None)?;
        let code = format!("{YIELD_TO_RUST}\n__neo.invoke('test.hang', {{}});\nreturn 1;");
        assert_eq!(returned(run_code(&rig, &run, &code).await)?, json!(1));
        run.stop(StopReason::ScriptReturned);
        let mut ops = run.close_ops();
        within(Duration::from_secs(5), async {
            while ops.join_next().await.is_some() {}
        })
        .await?;
        let names: Vec<&str> = run
            .report()
            .not_awaited
            .iter()
            .map(|line| line.name)
            .collect();
        assert_eq!(
            names,
            ["test.hang"],
            "the op the script left running was admitted, then cut"
        );
        Ok(())
    })
}

#[test]
fn a_page_brand_revives_into_one_page_object() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let code = r#"
            const opened = await context.newPage();
            const echoed = await __neo.invoke("test.echo", { page: opened });
            return { same: echoed.page === opened, brand: opened.toJSON(), url: opened.url() };"#;
        let value = returned(script(&rig, code).await?)?;
        assert_eq!(
            value.get("same"),
            Some(&json!(true)),
            "a page handed back is the same object"
        );
        let brand = value.get("brand").ok_or("a brand")?;
        assert_eq!(brand.get("$neo"), Some(&json!("page")));
        assert!(
            brand.get("id").is_none() && brand.get("tab").is_some_and(Value::is_i64),
            "the handle carries only the browser's tab: {brand}"
        );
        assert_eq!(
            value.get("url"),
            Some(&json!("about:blank")),
            "page facts from the reply feed the sync accessors"
        );
        Ok(())
    })
}

/// M1 handoff line 4. neo-playwright carries a result 297 JSON levels deep, and a reply's
/// value is revived on the run's 512 KiB stack. This one is 5,000 objects deep, with a brand at
/// the bottom, and goes to `revive` as a reply's value does: a reply listener swaps it in, so no
/// JSON parse or Rust bound stands between it and `revive`.
#[test]
fn a_result_far_deeper_than_the_js_stack_revives_whole() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let code = r#"
            let deep = { bottom: { $neo: "bytes", base64: "AQI=" } };
            for (let level = 0; level < 5000; level++) deep = { down: deep };
            let feed = true;
            __neo.onReply((envelope) => {
              if (feed) { feed = false; envelope.ok = deep; }
            });
            const revived = await __neo.invoke("test.echo", {});
            let depth = 0;
            let node = revived;
            while (node.down !== undefined) { node = node.down; depth++; }
            const bottom = node.bottom instanceof Uint8Array ? Array.from(node.bottom) : node.bottom;
            return { depth, same: revived === deep, bottom };"#;
        assert_eq!(
            returned(script(&rig, code).await?)?,
            json!({ "depth": 5000, "same": true, "bottom": [1, 2] }),
            "every level is walked, in place, and the brand at the bottom is revived"
        );
        Ok(())
    })
}

/// An op's input is made plain JSON on the run's 512 KiB stack, where recursion overflowed
/// past 17 nested arrays or 51 nested objects in a debug build (measured here), and a
/// Playwright locator's parsed selector with `:scope` inside `:has()` is 28 levels deep. These go
/// 120 levels deep, of each kind, through a real op and back. The door's JSON parse takes 127
/// levels in all, so that, not the realm's stack, is how deep an input can go.
#[test]
fn an_input_far_deeper_than_the_js_stack_reaches_its_op_whole() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let code = r#"
            const nest = (wrap) => {
              let value = "bottom";
              for (let level = 0; level < 120; level++) value = wrap(value);
              return value;
            };
            const walk = (value, down) => {
              let depth = 0;
              while (typeof value === "object") { value = down(value); depth++; }
              return [depth, value];
            };
            const inObject = (value) => ({ down: value });
            const inArray = (value) => [value];
            const objects = await __neo.invoke("test.echo", { deep: nest(inObject) });
            const arrays = await __neo.invoke("test.echo", { deep: nest(inArray) });
            return {
              objects: walk(objects.deep, (value) => value.down),
              arrays: walk(arrays.deep, (value) => value[0]),
            };"#;
        assert_eq!(
            returned(script(&rig, code).await?)?,
            json!({ "objects": [120, "bottom"], "arrays": [120, "bottom"] }),
            "every level reaches the op and comes back"
        );
        Ok(())
    })
}

/// A Proxy around an array answers whatever `length` its trap chooses, and the
/// input codec counts its items as `Array.prototype.map` did, by that length as a whole number of
/// at least 0: a length in text counts, a fraction is cut and a negative is none. Each item it
/// lacks is a hole, sent as null.
#[test]
fn a_proxy_array_has_as_many_items_as_map_would_count() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let code = r#"
            const answering = (length) => new Proxy([], {
              get: (target, key) => (key === "length" ? length : target[key]),
            });
            const sent = async (length) =>
              (await __neo.invoke("test.echo", { items: answering(length) })).items;
            return { text: await sent("2"), fraction: await sent(1.5), negative: await sent(-1) };"#;
        assert_eq!(
            returned(script(&rig, code).await?)?,
            json!({ "text": [null, null], "fraction": [null], "negative": [] }),
            "the copy has the items map would have made, holes as null"
        );
        Ok(())
    })
}

/// The Playwright prelude's page and element revivers make a `Page` for each tab they meet, so
/// the order `revive` meets brands in is the order of `context.pages()`. It meets them depth
/// first, in each object's key order, and hands each brand to its reviver whole, assigning what
/// comes back in place.
#[test]
fn revive_visits_brands_in_pre_order_and_key_order_and_replaces_each_whole() -> Result<(), TestError>
{
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let code = r#"
            const seen = [];
            __neo.brands.register("probe", (json) => { seen.push(json.n); return { revived: json.n }; });
            const items = [{ $neo: "probe", n: "b" }, { deeper: { $neo: "probe", n: "c" } }];
            // Key order puts integer keys first, ascending: 2, 10, zeta, alpha.
            const value = {
              zeta: items,
              2: { $neo: "probe", n: "a", inner: { $neo: "probe", n: "never" } },
              alpha: { $neo: "probe", n: "d" },
              10: { plain: true },
            };
            let feed = true;
            __neo.onReply((envelope) => {
              if (feed) { feed = false; envelope.ok = value; }
            });
            const revived = await __neo.invoke("test.echo", {});
            return {
              seen,
              inPlace: revived === value && revived.zeta === items,
              whole: revived[2],
              revived: [revived.zeta[0], revived.zeta[1].deeper, revived.alpha],
              untouched: revived[10],
            };"#;
        assert_eq!(
            returned(script(&rig, code).await?)?,
            json!({
                "seen": ["a", "b", "c", "d"],
                "inPlace": true,
                "whole": { "revived": "a" },
                "revived": [{ "revived": "b" }, { "revived": "c" }, { "revived": "d" }],
                "untouched": { "plain": true },
            }),
            "depth first in key order, a brand whole and never what is inside it"
        );
        Ok(())
    })
}

#[test]
fn the_run_page_learns_its_tab_from_the_call_that_opened_it() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let code = r#"
            const before = page.toJSON();
            const touched = await __neo.invoke("test.touch", { page });
            return { before, after: page.toJSON(), touched };"#;
        let value = returned(script(&rig, code).await?)?;
        assert_eq!(
            value.pointer("/before/tab"),
            Some(&Value::Null),
            "no tab until a call needs one"
        );
        assert_eq!(
            value.pointer("/after/tab"),
            value.pointer("/touched/tab"),
            "the same `page` object now names the tab the door opened for it"
        );
        Ok(())
    })
}

#[test]
fn bytes_cross_the_bridge_both_ways() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let code = r#"
            const results = [];
            for (let length = 0; length <= 5; length++) {
              const bytes = new Uint8Array(length).map((_, i) => 250 + i);
              const back = await __neo.invoke("test.echo", { bytes });
              results.push(back.bytes instanceof Uint8Array ? Array.from(back.bytes) : back.bytes);
            }
            return results;"#;
        assert_eq!(
            returned(script(&rig, code).await?)?,
            json!([
                [],
                [250],
                [250, 251],
                [250, 251, 252],
                [250, 251, 252, 253],
                [250, 251, 252, 253, 254]
            ]),
            "every padding length survives the bytes brand"
        );
        Ok(())
    })
}

#[test]
fn image_bytes_have_buffer_identity_and_header_reads_in_quickjs() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let code = r"
            const { image } = await __neo.invoke('test.echo', {
              image: Buffer.from([9, 0x89, 0x50, 0x4e, 0x47, 8])
            });
            const header = image.subarray(1, 5);
            return [Buffer.isBuffer(image), image instanceof Buffer,
              header instanceof Buffer, header.readUInt32BE(), header.readUInt32LE(),
              header.readInt32BE(),
              header.readUInt16BE(), header.readUInt16LE(), header.readUInt8(),
              header.equals(Buffer.from('89504e47', 'hex')), header.toString('base64')];";
        assert_eq!(
            returned(script(&rig, code).await?)?,
            json!([
                true,
                true,
                true,
                0x8950_4e47_u32,
                0x474e_5089_u32,
                -1_991_225_785,
                0x8950,
                0x5089,
                0x89,
                true,
                "iVBORw=="
            ]),
            "the bytes reviver supplies the run's Buffer, with unsigned reads on its view"
        );
        Ok(())
    })
}

#[test]
fn input_the_codec_refuses_is_refused_and_recorded_by_the_door() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let code = r#"
            try {
              await __neo.invoke("test.echo", { nested: { callback: () => 1 } });
            } catch (e) {
              return { code: e.code, owner: e.owner, delivery: e.delivery, message: e.message, op: e.operationId };
            }"#;
        let refusal = returned(script(&rig, code).await?)?;
        assert_eq!(refusal.get("code"), Some(&json!("invalid_input")));
        assert_eq!(refusal.get("owner"), Some(&json!("script")));
        assert_eq!(refusal.get("delivery"), Some(&json!("not_sent")));
        let message = refusal
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or_default();
        assert!(
            message.contains("input.nested.callback is a function"),
            "the codec's reason, with its path: {message}"
        );
        let operation = refusal
            .get("op")
            .and_then(Value::as_str)
            .ok_or("an op id")?
            .parse()?;
        rig.sink.flush().await?;
        let row = rig
            .store
            .operation(operation)
            .await?
            .ok_or("the refusal is on the record")?;
        assert_eq!(row.outcome, Some(Outcome::Error));
        assert_eq!(row.delivery, Some(Delivery::NotSent));
        Ok(())
    })
}

/// Each JS escape has one backslash, so QuickJS creates an unpaired UTF-16 unit rather than
/// literal backslash-u text. Rust must receive replacement characters at the JSON boundary.
#[test]
fn lone_surrogates_in_returned_strings_become_replacement_characters() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        for (code, expected) in [
            (r"return 'a\ud83d';", "a�"),
            (r"return '\udc00b';", "�b"),
            (r"return '\ud83d\ud83d\ude00\udc00';", "�😀�"),
        ] {
            assert_eq!(
                returned(script(&rig, code).await?)?,
                json!(expected),
                "only unpaired units become replacement characters: {code}"
            );
        }
        Ok(())
    })
}

#[test]
fn lone_surrogates_in_nested_returned_data_become_replacement_characters() -> Result<(), TestError>
{
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let code = r"
            return {
              object: { ['key\ud83d']: '\udc00' },
              array: ['a\ud83d', { ['key\udc00']: ['\ud83dX\udc00'] }],
              literal: '\\ud83d',
            };";
        assert_eq!(
            returned(script(&rig, code).await?)?,
            json!({
                "object": { "key�": "�" },
                "array": ["a�", { "key�": ["�X�"] }],
                "literal": r"\ud83d",
            }),
            "nested values and property names cross whole, while literal escape text stays literal"
        );
        Ok(())
    })
}

#[test]
fn lone_surrogates_in_operation_inputs_become_replacement_characters() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let code = r"
            return await __neo.invoke('test.echo', {
              high: 'a\ud83d', low: '\udc00b',
              nested: { ['key\ud83d']: ['\ud83dX\udc00'] },
              literal: '\\ud83d',
            });";
        assert_eq!(
            returned(script(&rig, code).await?)?,
            json!({
                "high": "a�", "low": "�b",
                "nested": { "key�": ["�X�"] },
                "literal": r"\ud83d",
            }),
            "the real echo method receives decoded input instead of an invalid-input refusal"
        );
        Ok(())
    })
}

#[test]
fn well_formed_surrogate_pairs_and_other_strings_cross_unchanged() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let code = r#"
            const values = [
              '', 'ASCII / "quoted" \'single\' \\ slash',
              '\u0000\b\t\n\f\r\u001f\u007f', 'e\u0301',
              '\u007f\u0080\ud7ff\ue000\ufffd\ufffe\uffff',
              '🦊', '\ud83d\ude00', '\ud800\udc00', '\udbff\udfff',
              '\\ud83d\\udc00',
            ];
            const echoed = await __neo.invoke('test.echo', { values });
            return { direct: values, echoed: echoed.values };"#;
        let expected = json!([
            "",
            "ASCII / \"quoted\" 'single' \\ slash",
            "\0\x08\t\n\x0c\r\u{001f}\u{007f}",
            "e\u{0301}",
            "\u{007f}\u{0080}\u{d7ff}\u{e000}�\u{fffe}\u{ffff}",
            "🦊",
            "😀",
            "\u{10000}",
            "\u{10ffff}",
            r"\ud83d\udc00",
        ]);
        assert_eq!(
            returned(script(&rig, code).await?)?,
            json!({ "direct": &expected, "echoed": &expected }),
            "controls, combining marks, Unicode boundaries and valid pairs retain their exact value"
        );
        Ok(())
    })
}

#[test]
fn lone_surrogates_in_logs_are_repaired_without_decoding_opaque_text() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let end = script(
            &rig,
            r"
                console.log('high\ud800', '\\ud800');
                const error = new Error('message\udc00');
                error.name = 'Name\ud800';
                console.error(error);
                console.log({ value: '\ud800' });
                __neo_log('warn\ud800', 'native\udc00');
                return 1;",
        )
        .await?;
        assert!(
            matches!(end.outcome, ScriptOutcome::Returned(value) if value == json!(1)),
            "all console and direct native calls complete through the scalar text boundary"
        );
        let (lines, dropped) = end.logs.into_parts();
        assert_eq!(
            lines,
            vec![
                LogLine {
                    level: LogLevel::Log,
                    text: r"high� \ud800".to_owned(),
                },
                LogLine {
                    level: LogLevel::Error,
                    text: "Name�: message�".to_owned(),
                },
                LogLine {
                    level: LogLevel::Log,
                    text: r#"{"value":"\ud800"}"#.to_owned(),
                },
                LogLine {
                    level: LogLevel::Log,
                    text: "native�".to_owned(),
                },
            ],
            "raw console/native text is scalar text, while a formatted object's escapes stay literal"
        );
        assert_eq!(dropped, 0);
        Ok(())
    })
}

#[test]
fn surrogate_wrappers_preserve_native_non_string_type_errors() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let code = r"
            const rejected = [];
            for (const call of [
              () => __neo_invoke(1, '{}', ''),
              () => __neo_invoke('test.echo', 1, ''),
              () => __neo_invoke('test.echo', '{}', 1),
              () => __neo_log(1, ''),
              () => __neo_log('log', 1),
            ]) {
              try { await call(); rejected.push(false); }
              catch (error) { rejected.push(error instanceof TypeError); }
            }
            return rejected;";
        assert_eq!(
            returned(script(&rig, code).await?)?,
            json!([true, true, true, true, true]),
            "normalization cannot coerce native arguments that the Rust bindings reject"
        );
        Ok(())
    })
}

#[test]
fn lone_surrogates_in_thrown_values_keep_the_script_s_error() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        for (code, expected) in [
            (r"throw 'high\ud800-low\udc00';", "high�-low�"),
            (
                r"
                    const error = new Error('message\udc00');
                    error.name = 'Name\ud800';
                    error.stack = 'stack\ud800';
                    throw error;",
                "Name�: message�",
            ),
        ] {
            let error = failed(script(&rig, code).await?)?;
            assert_eq!(
                (error.owner(), error.code(), error.message()),
                (ErrorOwner::Script, ErrorCode::SCRIPT_ERROR, expected),
                "settling a malformed thrown string must preserve its original error ownership"
            );
        }
        Ok(())
    })
}

#[test]
fn surrogate_repair_keeps_json_grammar_strict_and_key_order() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let code = r#"
            const malformed = [
              String.raw`{"value":"\ud800\q"}`,
              String.raw`{"value":"\ud800\u12"}`,
              String.raw`{"value":"\ud800\u12xz"}`,
              String.raw`{"value":"\ud800\Udc00"}`,
              String.raw`{"value":"\ud800"} trailing`,
              String.raw`{"value":\ud800}`,
              String.raw`{"value":"\ud800`,
            ];
            const errors = [];
            for (const input of malformed) {
              const reply = JSON.parse(await __neo_invoke('test.echo', input, ''));
              errors.push(reply.err?.code);
            }
            const reply = JSON.parse(await __neo_invoke('test.echo',
              String.raw`{"\ud800":1,"\udc00":2,"__proto__":{"value":"\ud800"}}`, ''));
            return { errors, keys: reply.ok };"#;
        assert_eq!(
            returned(script(&rig, code).await?)?,
            json!({
                "errors": vec!["invalid_input"; 7],
                "keys": { "�": 2, "__proto__": { "value": "�" } },
            }),
            "only complete surrogate tokens are repaired; key collisions keep the parser's last value"
        );
        Ok(())
    })
}

/// Rust String/Value senders already contain scalar text. This raw native fixture injects
/// malformed JSON defensively and observes numeric code units before the result boundary can
/// repair anything, so a broken incoming reader cannot pass through outgoing normalization.
#[test]
fn surrogate_wire_readers_repair_before_script_observation() -> Result<(), TestError> {
    on_neo_runtime(async {
        let runtime = AsyncRuntime::new()?;
        let context = AsyncContext::full(&runtime).await?;
        let result: Result<String, String> = context
            .async_with(async |ctx| {
                let result = async {
                    let invoke = |name: String, input: String, site: String| {
                        let reply = match name.as_str() {
                            "fixture.raw�" => {
                                assert_eq!(site, "site�");
                                assert_eq!(
                                    input,
                                    r#" {"\uD83d\uDE00":"\ud83D\ude00","literal":"\\ud800","key�":"�\uD800\uDc00�"} "#,
                                    "unchanged tokens retain hex spelling, whitespace and literal escapes"
                                );
                                "{}"
                            }
                            "fixture.reply" => {
                                r#"{"ok":{"\ud800":"\udc00","pair":"\uD83d\uDe00","literal":"\\ud800"}}"#
                            }
                            "fixture.refuse" => {
                                r#"{"err":{"code":"\ud800","owner":"script","delivery":"not_sent","retryable":true,"operationId":"fixture.1"}}"#
                            }
                            _ => panic!("unexpected fixture call: {name}"),
                        };
                        async move { reply.to_owned() }
                    };
                    ctx.globals()
                        .set("__neo_invoke", Func::from(Async(invoke)))?;
                    ctx.globals()
                        .set("__neo_log", Func::from(|_level: String, _text: String| {}))?;
                    ctx.eval::<(), _>(include_str!("js/bootstrap.js"))?;
                    let promise: Promise<'_> = ctx.eval(
                        r#"
                        (async () => {
                          const apply = Reflect.apply;
                          const charCodeAt = String.prototype.charCodeAt;
                          const codes = text => {
                            const units = [];
                            for (let i = 0; i < text.length; i++)
                              units[units.length] = apply(charCodeAt, text, [i]);
                            return units;
                          };
                          const raw = String.raw` {"\uD83d\uDE00":"\ud83D\ude00","literal":"\\ud800","key\ud800":"\uD800\uD800\uDc00\udc00"} `;
                          const init = String.raw`{"value":"\ud800"}`;
                          const seen = {};
                          __neo.provide('fixtureInit', init => init.value);
                          __neo.onReply(reply => {
                            if (reply.err) seen.refusal = codes(reply.err.code);
                          });
                          String.prototype.toWellFormed = () => 'bypassed';
                          String.prototype.charCodeAt = () => 0;
                          String.prototype.includes = () => false;
                          String.prototype.slice = () => '';
                          Array.prototype.join = () => 'bypassed';
                          Reflect.apply = () => 'bypassed';
                          JSON.parse = () => ({ bypassed: true });
                          return await __neo.run(async (...args) => {
                            seen.init = codes(args[args.length - 1]);
                            await __neo_invoke('fixture.raw\ud800', raw, 'site\udc00');
                            const reply = await __neo.invoke('fixture.reply', {});
                            const key = Object.keys(reply)[0];
                            seen.key = codes(key);
                            seen.value = codes(reply[key]);
                            seen.pair = codes(reply.pair);
                            seen.literal = codes(reply.literal);
                            __neo.refuse('fixture.refuse', 'unused', 'unused');
                            return seen;
                          }, init);
                        })()"#,
                    )?;
                    promise.into_future::<String>().await
                }
                .await;
                result.map_err(|error| error.to_string())
            })
            .await;
        assert_eq!(
            serde_json::from_str::<Value>(&result?)?,
            json!({ "ok": {
                "init": [65533], "key": [65533], "value": [65533],
                "pair": [55357, 56832], "literal": [92, 117, 100, 56, 48, 48],
                "refusal": [65533],
            }}),
            "init, op and refusal readers repair before JS observes them, despite mutated intrinsics"
        );
        Ok(())
    })
}

/// Only the browser-facing leaves are doubles: locator construction, the bootstrap, QuickJS,
/// JSON decoding and dispatch remain real. The leaves assert what a Rust operation receives.
#[test]
fn lone_surrogates_in_fill_values_and_locator_text_reach_rust() -> Result<(), TestError> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct FillInput {
        #[serde(rename = "call")]
        _call: Value,
        target: Value,
        strict: String,
        value: String,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct CountInput {
        #[serde(rename = "call")]
        _call: Value,
        target: Value,
    }

    on_neo_runtime(async {
        let mut rig = TestRig::new().await?;
        let page = rig.owner_tab("https://strings.example/").await?;
        let mut registry = RegistryBuilder::default();
        registry.define(TaskOp {
            name: "locator.fill",
            effect: Effect::Write,
            answer: |input: FillInput| {
                assert_eq!(input.value, "value�-low�");
                assert_eq!(input.strict, "strict");
                assert_eq!(
                    input.target.pointer("/chunks/0/parts"),
                    Some(&json!([{
                        "name": "text", "body": "selector�-low�", "source": "selector�-low�",
                    }])),
                    "raw selector text is normalized inside the decoded locator too"
                );
                Ok(Value::Null)
            },
        })?;
        registry.define(TaskOp {
            name: "locator.count",
            effect: Effect::Read,
            answer: |input: CountInput| {
                // getByText JSON-quotes its argument before crossing the bridge. These are
                // already well-formed strings of escape characters, so decoding them again
                // here would change the selector's meaning rather than repair the transport.
                assert_eq!(
                    input.target.pointer("/chunks/0/parts"),
                    Some(&json!([{
                        "name": "internal:text",
                        "body": r#""label\ud83d-low\udc00"i"#,
                        "source": r#""label\ud83d-low\udc00"i"#,
                    }])),
                    "the prelude's existing selector escapes remain literal at the Rust boundary"
                );
                Ok(json!(1))
            },
        })?;
        rig.dispatcher = Arc::new(Dispatcher::new(
            registry.build(),
            Vec::new(),
            rig.sink.clone(),
            Arc::clone(&rig.link),
            Arc::clone(&rig.tabs),
            Observer::unrecorded(),
        ));
        let (run, _guard) = rig.run(BUDGET, None)?;
        let script = Script {
            code: r"
                await page.locator('text=selector\ud83d-low\udc00').fill('value\ud83d-low\udc00');
                return await page.getByText('label\ud83d-low\udc00').count();"
                .to_owned(),
            page: Some(page),
            pages: Vec::new(),
            observed: None,
        };
        assert_eq!(
            returned(run_script(&run, &rig.dispatcher, script).await)?,
            json!(1),
            "both public prelude calls reach their Rust operation with the contracted input"
        );
        Ok(())
    })
}

#[test]
fn the_return_value_is_made_json_safe() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let code = r"
            const loop = { a: 1 };
            loop.self = loop;
            return { big: 10n, fn: () => 1, loop, missing: undefined, bytes: new Uint8Array([1]) };";
        assert_eq!(
            returned(script(&rig, code).await?)?,
            json!({
                "big": "10",
                "loop": { "a": 1, "self": "[Circular]" },
                "bytes": { "$neo": "bytes", "base64": "AQ==" },
            }),
            "a model always gets JSON back, whatever the script returned"
        );
        assert_eq!(
            returned(script(&rig, "const nothing = 1;").await?)?,
            Value::Null,
            "no return is null"
        );
        Ok(())
    })
}

#[test]
fn a_return_value_over_the_limit_is_refused() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let error = failed(script(&rig, "return 'x'.repeat(300 * 1024);").await?)?;
        assert_eq!(
            (error.owner(), error.code()),
            (ErrorOwner::Script, ErrorCode::RESULT_TOO_LARGE)
        );
        assert!(
            error.message().contains("Buffer.from(text)"),
            "text never becomes a blob, and the message says how to return it: {}",
            error.message()
        );
        Ok(())
    })
}

#[test]
fn bytes_over_the_limit_come_back_as_blobs() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let end = script(
            &rig,
            "const big = new Uint8Array(400 * 1024).fill(7); \
             return { big, small: Buffer.from('hi'), note: 'kept' };",
        )
        .await?;
        let blobs: Vec<(String, usize, bool)> = end
            .blobs
            .iter()
            .map(|blob| {
                (
                    blob.id.to_string(),
                    blob.bytes.len(),
                    blob.bytes.iter().all(|byte| *byte == 7),
                )
            })
            .collect();
        assert_eq!(blobs, vec![("b0".to_owned(), 400 * 1024, true)]);
        assert_eq!(
            returned(end)?,
            json!({
                "big": { "$neo": "blob", "id": "b0", "size": 400 * 1024 },
                "small": { "$neo": "bytes", "base64": "aGk=" },
                "note": "kept",
            }),
            "only what does not fit moves; small bytes stay inline"
        );
        // A screenshot-sized value encodes within the realm's heap: the bootstrap uses the
        // engine's own base64.
        let end = script(&rig, "return new Uint8Array(6 * 1024 * 1024).fill(1);").await?;
        assert_eq!(
            end.blobs.first().map(|blob| blob.bytes.len()),
            Some(6 * 1024 * 1024)
        );
        assert_eq!(
            returned(end)?,
            json!({ "$neo": "blob", "id": "b0", "size": 6 * 1024 * 1024 })
        );
        let end = script(&rig, "return Buffer.from('fits');").await?;
        assert!(end.blobs.is_empty());
        assert_eq!(
            returned(end)?,
            json!({ "$neo": "bytes", "base64": "Zml0cw==" })
        );
        Ok(())
    })
}

#[test]
fn console_lines_come_back_with_their_level() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let end = script(
            &rig,
            "console.log('a', 1, { b: 2 }); console.warn('careful'); return 0;",
        )
        .await?;
        let (lines, dropped) = end.logs.into_parts();
        assert_eq!(
            lines,
            vec![
                LogLine {
                    level: LogLevel::Log,
                    text: r#"a 1 {"b":2}"#.to_owned()
                },
                LogLine {
                    level: LogLevel::Warn,
                    text: "careful".to_owned()
                },
            ]
        );
        assert_eq!(dropped, 0);
        Ok(())
    })
}

/// The two forms QuickJS reports a full heap in, which `run_script::is_out_of_memory` relies on:
/// rquickjs commits only to an exception at the limit, so this pins what that exception is, on
/// the real engine. A large allocation that fails leaves room for an `InternalError`; a heap
/// filled to the brim by small ones cannot build one, and QuickJS throws `null`. A small limit
/// keeps the fill quick, so the long-task bound never cuts it short on a loaded machine.
#[test]
fn a_full_heap_is_reported_in_quickjs_s_two_forms() -> Result<(), TestError> {
    let runtime = Runtime::new()?;
    let context = Context::full(&runtime)?;
    runtime.set_memory_limit(8 * 1024 * 1024);
    // A list of small objects has no backing store to grow, so its last failed allocation is
    // small and leaves no room for the error; an array of `{}` can fail on its store instead.
    for (fill, expected) in [
        (
            "held = [held, new Array(1e5).fill(7)]",
            "InternalError: out of memory",
        ),
        ("held = { next: held }", "null"),
    ] {
        let code = format!(
            "(() => {{ let held = null; try {{ for (;;) {fill}; }} catch (e) {{ held = null; \
             return e === null ? 'null' : e.name + ': ' + e.message }} }})()"
        );
        let got = context.with(|ctx| ctx.eval::<String, _>(code.as_str()))?;
        assert_eq!(got, expected, "{fill}");
    }
    Ok(())
}

#[test]
fn a_full_heap_is_neo_s_out_of_memory_with_its_limit() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        for fill in [
            // A large allocation fails: QuickJS's InternalError.
            "const chunks = []; for (;;) chunks.push(new Array(1e6).fill(7));",
            // Small objects fill the heap to the brim: QuickJS throws null, and the bootstrap
            // must still build its reply once the script's frames have let go of them.
            "let held = null; for (;;) held = { next: held };",
        ] {
            let error = failed(script(&rig, fill).await?)?;
            assert_eq!(
                (error.owner(), error.code()),
                (ErrorOwner::Neo, ErrorCode::OUT_OF_MEMORY),
                "the heap cap stops the script, not the process: {fill}: {error}"
            );
            assert!(
                error
                    .message()
                    .contains("the script ran out of its 128 MiB memory limit"),
                "the error names the limit: {fill}: {error}"
            );
        }
        Ok(())
    })
}

/// An ordinary throw keeps its own error. A script's own `throw null` reads as out of memory:
/// the rule's one limit, since the realm cannot vouch which allocation failed.
#[test]
fn an_ordinary_throw_is_the_script_s_error_and_a_thrown_null_is_out_of_memory()
-> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let error = failed(script(&rig, "throw new Error('boom')").await?)?;
        assert_eq!(
            (error.owner(), error.code()),
            (ErrorOwner::Script, ErrorCode::SCRIPT_ERROR)
        );
        assert!(error.message().starts_with("Error: boom"), "{error}");
        let error = failed(script(&rig, "throw undefined").await?)?;
        assert_eq!(
            (error.owner(), error.code()),
            (ErrorOwner::Script, ErrorCode::SCRIPT_ERROR),
            "only null is the engine's form: {error}"
        );
        let error = failed(script(&rig, "throw null").await?)?;
        assert_eq!(
            (error.owner(), error.code()),
            (ErrorOwner::Neo, ErrorCode::OUT_OF_MEMORY)
        );
        Ok(())
    })
}

#[test]
fn an_endless_loop_is_a_long_task() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let started = Instant::now();
        let error = failed(script(&rig, "for (;;) {}").await?)?;
        assert_eq!(
            (error.owner(), error.code()),
            (ErrorOwner::Script, ErrorCode::LONG_TASK)
        );
        assert!(
            started.elapsed() < Defaults::JS_SLICE_BUDGET * 2,
            "the slice budget, not the run's deadline, frees the worker"
        );
        let microtasks = failed(script(&rig, "for (;;) { await null; }").await?)?;
        assert_eq!(
            microtasks.code(),
            ErrorCode::LONG_TASK,
            "a microtask loop never yields to tokio either"
        );
        Ok(())
    })
}

/// A script that never yields keeps its worker until the slice budget or the deadline (both
/// read by the interrupt handler itself); one that yields lets its run's stop land, and then
/// the handler ends the JS in the middle of a busy stretch.
#[test]
fn a_stop_interrupts_running_javascript_at_once() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let (run, _guard) = rig.run(BUDGET, None)?;
        let stopper = Arc::clone(&run);
        tokio::spawn(async move {
            time::sleep(Duration::from_millis(200)).await;
            stopper.stop(StopReason::CallerLeft);
        });
        let started = Instant::now();
        let busy = r"
            for (;;) {
              const end = Date.now() + 50;
              while (Date.now() < end) {}
              await new Promise((resolve) => setTimeout(resolve, 1));
            }";
        let end = run_code(&rig, &run, busy).await;
        assert!(
            matches!(end.outcome, ScriptOutcome::Stopped),
            "{:?}",
            end.outcome
        );
        assert!(
            started.elapsed() < Defaults::JS_SLICE_BUDGET,
            "the interrupt handler reads the stop, well before the slice budget"
        );
        assert_eq!(run.stop_reason(), Some(StopReason::CallerLeft));
        Ok(())
    })
}

#[test]
fn a_script_awaiting_forever_ends_a_grace_after_the_stop() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let (run, _guard) = rig.run(BUDGET, None)?;
        let stopper = Arc::clone(&run);
        tokio::spawn(async move {
            time::sleep(Duration::from_millis(100)).await;
            stopper.stop(StopReason::Shutdown);
        });
        let started = Instant::now();
        let end = run_code(&rig, &run, "await new Promise(() => {});").await;
        assert!(
            matches!(end.outcome, ScriptOutcome::Stopped),
            "{:?}",
            end.outcome
        );
        let elapsed = started.elapsed();
        assert!(
            elapsed >= Defaults::TEARDOWN_GRACE && elapsed < Defaults::TEARDOWN_GRACE * 2,
            "no JS runs to interrupt, so the grace ends it: {elapsed:?}"
        );
        Ok(())
    })
}

#[test]
fn the_deadline_stops_a_busy_script() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let (run, _guard) = rig.run(Duration::from_millis(300), None)?;
        let end = run_code(&rig, &run, "for (;;) {}").await;
        assert!(
            matches!(end.outcome, ScriptOutcome::Stopped),
            "{:?}",
            end.outcome
        );
        assert_eq!(
            run.stop_reason(),
            Some(StopReason::Deadline),
            "the interrupt handler watches the clock, so a busy run still meets its deadline"
        );
        Ok(())
    })
}

#[test]
fn timers_wait_clear_and_stop_at_the_deadline() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let code = r"
            let fired = false;
            const id = setTimeout(() => { fired = true; }, 10);
            clearTimeout(id);
            await new Promise((resolve) => setTimeout(resolve, 50));
            return fired;";
        assert_eq!(
            returned(script(&rig, code).await?)?,
            json!(false),
            "a cleared timer never fires"
        );

        let (run, _guard) = rig.run(Duration::from_millis(400), None)?;
        let started = Instant::now();
        let end = run_code(
            &rig,
            &run,
            "await new Promise((resolve) => setTimeout(resolve, 600000));",
        )
        .await;
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "the deadline caps the timer"
        );
        assert_eq!(
            run.stop_reason(),
            Some(StopReason::Deadline),
            "waking at the deadline stops the run there: {:?}",
            end.outcome
        );
        Ok(())
    })
}

/// Browser-oracle URL/base64 cases, run through the production bootstrap and both preludes.
/// Expectations agree between Node and Bun except iterator object key order, which is not
/// specified (Bun's order here), and the owner's pinned opaque-path/object-URL decisions.
#[test]
fn web_globals_match_the_browser_cases_in_the_real_run_realm() -> Result<(), TestError> {
    #[derive(serde::Deserialize)]
    struct Case {
        name: String,
        code: String,
        expected: Value,
    }
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let cases: Vec<Case> = serde_json::from_str(include_str!("fixtures/web_globals.json"))?;
        for case in cases {
            let body = serde_json::to_string(&case.code)?;
            let code = format!(
                r"const parts = (u) => [u.href, u.origin, u.protocol, u.username, u.password,
                    u.host, u.hostname, u.port, u.pathname, u.search, u.hash];
                try {{
                    const value = new Function('parts', {body})(parts);
                    return {{ ok: value === undefined ? '<undefined>' : value }};
                }} catch (error) {{ return {{ threw: error.name }}; }}",
            );
            let actual = returned(script(&rig, &code).await?)
                .map_err(|error| format!("{}: {error}", case.name))?;
            assert_eq!(actual, case.expected, "{}", case.name);
        }
        Ok(())
    })
}

/// A same-built bare-context baseline would miss a switch away from `JS_NewContext` that
/// silently dropped QuickJS-ng's base64/DOMException intrinsics. Pin the contract separately.
#[test]
fn web_globals_have_standard_descriptors_arity_and_shadowing() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let code = r"
            const names = ['URL', 'URLSearchParams', 'atob', 'btoa', 'DOMException'];
            return names.map((name) => {
                const d = Object.getOwnPropertyDescriptor(globalThis, name);
                return [typeof d.value, d.value.length, d.writable, d.enumerable, d.configurable];
            });";
        assert_eq!(
            returned(script(&rig, code).await?)?,
            json!([
                ["function", 1, true, false, true],
                ["function", 0, true, false, true],
                ["function", 1, true, false, true],
                ["function", 1, true, false, true],
                ["function", 2, true, false, true]
            ]),
            "the complete production realm exposes the standard interfaces"
        );
        assert_eq!(
            returned(script(&rig, "const URL = 1; let atob = 2; return [URL, atob];").await?)?,
            json!([1, 2]),
            "web interfaces are globals, not extra agent function parameters"
        );
        Ok(())
    })
}

/// Node-based corpus runs have their own abort interfaces; this pins the actual agent realm.
#[test]
fn abort_signals_cancel_an_event_wait_in_the_production_realm() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let code = r"
            const controller = new AbortController();
            const reason = { source: 'owner' };
            const seen = [];
            controller.signal.addEventListener('abort', () => seen.push(controller.signal.reason), { once: true });
            const waiting = context.waitForEvent('page', { signal: controller.signal, timeout: 0 });
            controller.abort(reason);
            controller.abort('ignored');
            const error = await waiting.catch(error => error);
            let thrown;
            try { controller.signal.throwIfAborted(); } catch (error) { thrown = error; }
            return [error.name, error.cause === reason, controller.signal.aborted,
                controller.signal.reason === reason, seen.length, thrown === reason];";
        assert_eq!(
            returned(script(&rig, code).await?)?,
            json!(["AbortError", true, true, true, 1, true]),
            "a standard controller cancels the real prelude with its exact reason, once"
        );
        Ok(())
    })
}

/// Signal dependencies are internal abort algorithms, unaffected by user event propagation.
#[test]
fn combined_abort_signals_survive_stopped_public_events() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let code = r"
            const source = new AbortController();
            source.signal.addEventListener('abort', event => event.stopImmediatePropagation());
            const combined = AbortSignal.any([source.signal]);
            const waiting = context.waitForEvent('page', { signal: combined, timeout: 0 });
            source.abort('cancelled');
            const error = await waiting.catch(error => error);
            return [combined.aborted, combined.reason, error.name, error.cause];";
        assert_eq!(
            returned(script(&rig, code).await?)?,
            json!([true, "cancelled", "AbortError", "cancelled"]),
            "a public event handler cannot suppress cancellation of a dependent wait"
        );
        Ok(())
    })
}

/// A deadline can pass before dispatch, so it must use the same class as host timeouts.
#[test]
fn local_event_deadlines_use_the_public_timeout_error_class() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let code = r"
            const clock = Date.now;
            let now = 0;
            Date.now = () => now++;
            try { await context.waitForEvent('page', { timeout: 1 }); }
            catch (error) { return [error.name, error instanceof TimeoutError, error.code]; }
            finally { Date.now = clock; }";
        assert_eq!(
            returned(script(&rig, code).await?)?,
            json!(["TimeoutError", true, "wait_timeout"]),
            "a locally expired event wait is an instance of the script's public TimeoutError"
        );
        Ok(())
    })
}

#[test]
fn invalid_web_global_input_is_owned_by_the_script_with_its_call_site() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        for (code, name) in [
            ("new URL('nope');", "TypeError"),
            ("atob('@');", "InvalidCharacterError"),
        ] {
            let error = failed(script(&rig, code).await?)?;
            assert_eq!(
                (error.owner(), error.code()),
                (ErrorOwner::Script, ErrorCode::SCRIPT_ERROR),
                "a local input error is never blamed on the host or Neo"
            );
            assert!(
                error.message().contains(name) && error.message().contains("run:1:"),
                "the agent's call site survives the factory frame: {error}"
            );
        }
        Ok(())
    })
}

#[test]
fn web_globals_preserve_binary_strings_and_empty_search_parameters() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let code = r"
            const bytes = Array.from({ length: 256 }, (_, i) => String.fromCharCode(i)).join('');
            const u = new URL('http://example.test/?a=1');
            const p = u.searchParams;
            u.href = 'https://other.test/?b=2';
            const refreshed = [...p];
            p.delete('b');
            return [atob(btoa(bytes)) === bytes, new URLSearchParams(null).size,
                new URLSearchParams(undefined).size, refreshed, p === u.searchParams, u.href,
                typeof URL.revokeObjectURL];";
        assert_eq!(
            returned(script(&rig, code).await?)?,
            json!([
                true,
                0,
                0,
                [["b", "2"]],
                true,
                "https://other.test/",
                "undefined"
            ]),
            "binary bytes round-trip and URL/searchParams keep one live list across href changes"
        );
        Ok(())
    })
}

#[test]
fn web_idl_search_parameters_convert_once_and_iterators_stay_exhausted() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let code = r"
            let reads = 0;
            const input = { get [Symbol.iterator]() {
                reads++;
                return function* () { yield ['a', '1']; };
            } };
            const params = new URLSearchParams(input);
            const iterator = params.entries();
            iterator.next(); iterator.next();
            params.append('b', '2');
            let conversions = 0;
            const item = { toString() { conversions++; return 'x'; } };
            try { new URLSearchParams([[item, item, item]]); } catch {}
            const record = new URLSearchParams({ '\ud800': 'first', '\ud801': 'second' });
            return [reads, iterator.next().done, conversions, record.toString()];";
        assert_eq!(
            returned(script(&rig, code).await?)?,
            json!([1, true, 3, "%EF%BF%BD=second"]),
            "WebIDL converts a sequence before checking pair length, and normalizes record keys"
        );
        Ok(())
    })
}

#[test]
fn web_parameter_constructor_converts_all_pairs_before_validation() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let code = r"
            function attempt(throwOnConversion) {
                const events = [];
                const lateError = new Error('later');
                const later = { toString() {
                    events.push('convert');
                    if (throwOnConversion) throw lateError;
                    return 'b';
                } };
                function* inner() {
                    try {
                        yield later;
                        yield '2';
                        events.push('inner exhausted');
                    } finally { events.push('inner closed'); }
                }
                function* outer() {
                    try {
                        yield ['a'];
                        yield inner();
                        events.push('outer exhausted');
                    } finally { events.push('outer closed'); }
                }
                try { new URLSearchParams(outer()); }
                catch (e) { return [e === lateError ? 'conversion error' : e.name, events]; }
            }
            return [attempt(true), attempt(false)];";
        assert_eq!(
            returned(script(&rig, code).await?)?,
            json!([
                [
                    "conversion error",
                    ["convert", "inner closed", "outer closed"]
                ],
                [
                    "TypeError",
                    [
                        "convert",
                        "inner exhausted",
                        "inner closed",
                        "outer exhausted",
                        "outer closed"
                    ]
                ]
            ])
        );
        Ok(())
    })
}

#[test]
fn web_base64_keeps_forgiving_decode_and_dom_exception_errors() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let code = r"
            const attempt = (f) => {
                try { return f(); } catch (e) {
                    return [e.name, e.code, e instanceof DOMException, e instanceof Error];
                }
            };
            const invalid = ['Y', 'YQ=', 'YQ===', '@', 'YQ\v=='].map(s => attempt(() => atob(s)));
            const missing = [atob, btoa].map(f => { try { f(); } catch (e) { return e.name; } });
            const u = new URL('http://example.test/');
            u.searchParams.toString = () => 'forged';
            u.searchParams.append('a', '1');
            return [atob(' Y\tQ\n=\f=\r '), atob('YR=='), atob('YQ'), invalid,
                attempt(() => btoa(String.fromCharCode(256))), attempt(() => btoa(String.fromCharCode(0xd800))), missing, u.search];";
        let invalid = json!(["InvalidCharacterError", 5, true, true]);
        assert_eq!(
            returned(script(&rig, code).await?)?,
            json!([
                "a",
                "a",
                "a",
                [&invalid, &invalid, &invalid, &invalid, &invalid],
                &invalid,
                &invalid,
                ["TypeError", "TypeError"],
                "?a=1"
            ]),
            "only Infra's ASCII whitespace is ignored; binary strings reject non-Latin-1 values"
        );
        Ok(())
    })
}

/// A two-byte pair must not buy 48 bytes of Rust storage outside the realm's heap cap.
/// The native's lower-bound scan refuses this result before allocating decoded pairs/output.
#[test]
fn pair_dense_web_parameters_fail_with_the_existing_memory_outcome() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let error = failed(script(&rig, "new URLSearchParams('=&'.repeat(1 << 23));").await?)?;
        assert_eq!(
            (error.owner(), error.code()),
            (ErrorOwner::Neo, ErrorCode::OUT_OF_MEMORY),
            "native bounds use QuickJS's allocation exception and the heap's own outcome"
        );
        Ok(())
    })
}

#[test]
fn web_url_setters_apply_after_conversion_to_the_current_live_state() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let code = r"
            const u = new URL('https://a.test/start?a=1');
            const p = u.searchParams;
            u.pathname = { toString() { u.search = '?b=2'; return '/next'; } };
            const linked = [u.href, p.toString(), new URL(u.href).searchParams.toString(), p === u.searchParams];
            u.pathname = { toString() { u.hostname = 'new.test'; return '/last'; } };
            const host = u.href;
            u.search = { toString() { u.pathname = '/changed'; return '?q=1'; } };
            const search = [u.href, p.toString()];
            try { u.href = { toString() { u.search = '?kept=1'; return 'not a URL'; } }; } catch {}
            let coerced = false;
            let illegalReceiver = false;
            const setHref = Object.getOwnPropertyDescriptor(URL.prototype, 'href').set;
            try { setHref.call({}, { toString() { coerced = true; return u.href; } }); }
            catch (e) { illegalReceiver = e instanceof TypeError; }
            return [linked, host, search, u.href, p.toString(), illegalReceiver, coerced];";
        assert_eq!(
            returned(script(&rig, code).await?)?,
            json!([
                ["https://a.test/next?b=2", "b=2", "b=2", true],
                "https://new.test/last?b=2",
                ["https://new.test/changed?q=1", "q=1"],
                "https://new.test/changed?kept=1",
                "kept=1",
                true,
                false
            ]),
            "conversion-time changes survive, and a held parameter list agrees with href"
        );
        Ok(())
    })
}

#[test]
fn web_linked_parameter_append_keeps_both_views_after_caught_oom() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        // A seventh of the run's heap: the value fits the heap, and the append's native work
        // (`form_serialize`, then the href rewrite) runs out of the same allowance.
        let value_chars = Defaults::JS_MEMORY_BYTES / 7;
        let code = r"
            const u = new URL('https://a.test/?a=1');
            const p = u.searchParams;
            const keys = p.keys();
            const first = keys.next().value;
            let error;
            try { p.append('x', 'a'.repeat(VALUE_CHARS)); }
            catch (e) { error = [e.name, e.message]; }
            const caught = [u.href, p.size, p.get('x'), p.toString(), p === u.searchParams];
            p.append({ toString() { u.search = '?b=2'; return 'c'; } }, '3');
            const added = keys.next().value;
            u.href = 'https://b.test/?x=1&y=2&z=3';
            return [error, caught, first, added, keys.next().value, u.href,
                p.toString(), p === u.searchParams];"
            .replace("VALUE_CHARS", &value_chars.to_string());
        assert_eq!(
            returned(script(&rig, &code).await?)?,
            json!([
                ["InternalError", "out of memory"],
                ["https://a.test/?a=1", 1, null, "a=1", true],
                "a",
                "c",
                "z",
                "https://b.test/?x=1&y=2&z=3",
                "x=1&y=2&z=3",
                true
            ])
        );
        Ok(())
    })
}

#[test]
fn web_linked_parameter_rewrites_keep_both_views_after_caught_oom() -> Result<(), TestError> {
    let runtime = Runtime::new()?;
    let context = Context::full(&runtime)?;
    let code = r"
        (() => {
            // The raw href fits the native budget. Updating it would encode each '%' as
            // '%25', so the setter rejects the longer input even after removing a pair.
            const raw = '%'.repeat(180);
            const u = new URL('https://a.test/?b=' + raw + '&a=1&z=9');
            const p = u.searchParams;
            const href = u.href;
            const cases = [() => p.delete('z'), () => p.sort(), () => p.set('b', raw + '%')];
            const failures = cases.map((mutate) => {
                try { mutate(); } catch (e) {
                    return [e.name, u.href === href, p === u.searchParams, [...p.keys()], p.get('b') === raw];
                }
            });
            p.set('b', '2');
            return JSON.stringify([failures, u.search, p.toString()]);
        })()";
    let result = context.with(|ctx| -> rquickjs::Result<String> {
        install_web_globals(&ctx, 4096)?;
        ctx.eval(code)
    })?;
    let failure = json!(["InternalError", true, true, ["b", "a", "z"], true]);
    assert_eq!(
        serde_json::from_str::<Value>(&result)?,
        json!([
            [&failure, &failure, &failure],
            "?b=2&a=1&z=9",
            "b=2&a=1&z=9"
        ])
    );
    Ok(())
}

#[test]
fn web_parameter_methods_check_receivers_before_coercing_arguments() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let code = r"
            const proto = URLSearchParams.prototype;
            const invalidReceivers = [Object.create(proto), new Proxy(new URLSearchParams(), {})];
            let conversions = 0;
            const arg = { toString() { conversions++; throw new Error('coercion ran'); } };
            const invalid = invalidReceivers.map(receiver =>
                ['append', 'delete', 'get', 'getAll', 'has', 'set', 'forEach'].map(method => {
                    try { Reflect.apply(proto[method], receiver, [arg, arg]); }
                    catch (e) { return e instanceof TypeError; }
                })
            );
            return [invalid, conversions];";
        assert_eq!(
            returned(script(&rig, code).await?)?,
            json!([[vec![true; 7], vec![true; 7]], 0])
        );
        Ok(())
    })
}

#[test]
fn web_parameter_serialization_never_calls_inherited_json_hooks() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let code = r"
            const results = [];
            for (const prototype of [Array.prototype, Object.prototype]) {
                const original = Object.getOwnPropertyDescriptor(prototype, 'toJSON');
                const u = new URL('https://a.test/');
                const p = u.searchParams;
                let calls = 0;
                try {
                    Object.defineProperty(prototype, 'toJSON', {
                        configurable: true,
                        get() { calls++; return () => { throw new Error('internal arrays must never serialize'); }; }
                    });
                    p.append('x', 'y');
                    p.append('a b', '+&');
                    results.push([u.href, p.toString(), calls, p === u.searchParams]);
                } finally {
                    if (original) Object.defineProperty(prototype, 'toJSON', original);
                    else delete prototype.toJSON;
                }
            }
            return results;";
        let expected = json!(["https://a.test/?x=y&a+b=%2B%26", "x=y&a+b=%2B%26", 0, true]);
        assert_eq!(
            returned(script(&rig, code).await?)?,
            json!([&expected, &expected]),
            "private list encoding passes only string pairs; user toJSON getters never run"
        );
        Ok(())
    })
}

#[test]
fn init_observation_orders_the_seed_before_later_replies() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let page = rig.owner_tab("https://cache.example/").await?;
        let (run, _guard) = rig.run(BUDGET, None)?;
        let script = Script {
            code: "await __neo.invoke('test.title', { page }); return page.url();".into(),
            page: Some(page.clone()),
            pages: vec![PageFact {
                task_id: None,
                viewport_size: None,
                workers: None,
                tab: page.tab,
                url: Some("https://seed.example/".into()),
                title: Some("Seed".into()),
                closed: false,
            }],
            observed: Some(Observation {
                seq: 100,
                events: 7,
                ..Observation::default()
            }),
        };
        assert_eq!(
            returned(run_script(&run, &rig.dispatcher, script).await)?,
            json!("https://seed.example/")
        );
        Ok(())
    })
}

/// A hand-made `AbortSignal` in the realm, which has no `AbortController` of its own.
const SIGNAL: &str = r"
    const listeners = []
    const signal = {
      aborted: false,
      reason: undefined,
      addEventListener(type, listener) { listeners.push(listener) },
      removeEventListener(type, listener) { listeners.splice(listeners.indexOf(listener), 1) },
    }
    const abort = (reason) => {
      signal.aborted = true
      signal.reason = reason
      for (const listener of [...listeners]) listener()
    }
";

#[test]
fn a_signal_aborts_the_op_it_was_given_through_the_bridge() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let code = format!(
            "{SIGNAL}
            const pending = __neo.invoke('test.abortable', {{}}, {{ signal }})
              .catch((error) => [error.code, error.owner, error.delivery, error.message])
            await new Promise((resolve) => setTimeout(resolve, 10))
            abort(new Error('foo bar'))
            return [await pending, listeners.length]"
        );
        assert_eq!(
            returned(script(&rig, &code).await?)?,
            json!([["aborted", "script", "not_sent", "foo bar"], 0]),
            "the reason reaches the op, and the realm stops listening once it answered"
        );
        Ok(())
    })
}

#[test]
fn an_abort_after_the_answer_and_a_call_without_a_signal_change_nothing() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let code = format!(
            "{SIGNAL}
            const echoed = await __neo.invoke('test.echo', {{ said: 'hi' }}, {{ signal }})
            abort('too late')
            const plain = await __neo.invoke('test.echo', {{ said: 'plain' }})
            return [echoed, plain, listeners.length]"
        );
        assert_eq!(
            returned(script(&rig, &code).await?)?,
            json!([{ "said": "hi" }, { "said": "plain" }, 0]),
            "an abortable call's input reaches the method unwrapped"
        );
        Ok(())
    })
}

#[test]
fn bridge_carries_the_pump_replies_an_answer_waits_for() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let (run, _guard) = rig.run(BUDGET, None)?;
        let bridge = super::Bridge::new(Arc::clone(&run), Arc::clone(&rig.dispatcher));
        for (input, ending) in [
            (r#"{"pumped":3}"#, "ok"),
            (r#"{"pumped":3,"fail":true}"#, "err"),
        ] {
            let reply = bridge
                .answer(bridge.submit("test.echo".into(), input, ""))
                .await;
            let wire: Value = serde_json::from_str(&reply)?;
            assert!(wire.get(ending).is_some(), "{reply}");
            assert_eq!(wire["pumped"], json!(3), "{reply}");
        }
        let reply = bridge
            .answer(bridge.submit("test.echo".into(), "{}", ""))
            .await;
        let wire: Value = serde_json::from_str(&reply)?;
        assert!(
            wire.get("pumped").is_none(),
            "an answer that waits for none says nothing: {reply}"
        );
        Ok(())
    })
}

#[test]
fn bridge_serializes_observations_only_with_page_facts() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let page = rig.owner_tab("https://facts.example/").await?;
        let (run, _guard) = rig.run(BUDGET, None)?;
        let bridge = super::Bridge::new(Arc::clone(&run), Arc::clone(&rig.dispatcher));
        let input = json!({ "page": page }).to_string();
        let reply = bridge
            .answer(bridge.submit("test.title".into(), &input, ""))
            .await;
        let wire: Value = serde_json::from_str(&reply)?;
        assert_eq!(wire["observed"], json!({ "seq": 1, "events": 0 }));
        assert_eq!(wire["pages"].as_array().map(Vec::len), Some(1));
        assert!(wire["pages"][0].get("observed").is_none());
        let reply = bridge
            .answer(bridge.submit("test.echo".into(), "{}", ""))
            .await;
        let wire: Value = serde_json::from_str(&reply)?;
        assert!(wire.get("observed").is_none());
        Ok(())
    })
}

/// Receipt lifetime is independent of JS delivery order, and a later navigation acknowledges
/// receipts it saw so completed producer history does not accumulate for the entire run.
#[test]
fn bridge_carries_completed_navigation_receipts_until_acknowledged() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let (run, _guard) = rig.run(BUDGET, None)?;
        let bridge = super::Bridge::new(Arc::clone(&run), Arc::clone(&rig.dispatcher));
        // The fake registry refuses goto; failed native producers are completed too.
        let producer = bridge.submit(
            "page.goto".into(),
            r#"{"publication":{"id":7,"acknowledged":[]}}"#,
            "",
        );
        // The producer's answer future has never been polled. A later reply must still
        // discover its already finished dispatcher result without waiting for that task.
        let later = bridge
            .answer(bridge.submit("test.echo".into(), "{}", ""))
            .await;
        let later: Value = serde_json::from_str(&later)?;
        assert_eq!(later["completedNavigations"], json!([7]));
        let first = bridge.answer(producer).await;
        let first: Value = serde_json::from_str(&first)?;
        assert!(first.get("err").is_some());
        assert_eq!(first["completedNavigations"], json!([7]));
        let next = bridge
            .answer(bridge.submit(
                "page.goto".into(),
                r#"{"publication":{"id":8,"acknowledged":[7]}}"#,
                "",
            ))
            .await;
        let next: Value = serde_json::from_str(&next)?;
        assert_eq!(next["completedNavigations"], json!([8]));
        Ok(())
    })
}

/// Background polls belong to the prelude, even when their first invocation is made while
/// a listener's registration frame is still on the script stack.
#[test]
fn background_operations_do_not_borrow_a_script_call_site() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let (run, _guard) = rig.run(BUDGET, None)?;
        let code =
            "__neo.invoke('test.pull', {});\nawait __neo.invoke('test.echo', {});\nreturn 1;";
        assert_eq!(returned(run_code(&rig, &run, code).await)?, json!(1));
        rig.sink.flush().await?;
        let detail = rig.store.run(run.id()).await?.ok_or("recorded run")?;
        let poll = detail
            .operations
            .iter()
            .find(|op| op.name == "test.pull")
            .ok_or("background poll")?;
        assert_eq!(poll.site, None);
        Ok(())
    })
}

/// Use real public prelude methods: the fake registry refuses their browser work, but those
/// operations still cross the actual QuickJS bridge and keep the caller's exact script line.
#[test]
fn awaited_playwright_calls_keep_separate_sites_in_helpers_and_concurrent_calls()
-> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let (run, _guard) = rig.run(BUDGET, None)?;
        let code = "await page.title().catch(() => {});\nawait page.content().catch(() => {});\nasync function helper() {\n  await page.title().catch(() => {});\n}\nawait helper();\nawait Promise.all([\n  page.title().catch(() => {}),\n  page.title().catch(() => {})\n]);\nreturn 1;";
        assert_eq!(returned(run_code(&rig, &run, code).await)?, json!(1));
        rig.sink.flush().await?;
        let detail = rig.store.run(run.id()).await?.ok_or("recorded run")?;
        let mut lines: Vec<_> = detail
            .operations
            .iter()
            .filter_map(|op| op.site.map(|site| site.line))
            .collect();
        lines.sort_unstable();
        assert_eq!(
            lines,
            [1, 2, 4, 8, 9],
            "each invocation owns its site through native awaits"
        );
        assert!(
            detail
                .operations
                .iter()
                .filter_map(|op| op.site)
                .all(|site| site.column > 0)
        );
        Ok(())
    })
}

#[test]
fn listener_registration_keeps_its_site_while_internal_event_work_has_none() -> Result<(), TestError>
{
    // The normal rig has no event registration and no lazy-page opener. Register a real
    // background method and seed a tab so this exercises the dispatcher, not refusal telemetry.
    struct Listen;
    impl Method for Listen {
        type Input = Value;
        type Output = Value;

        fn spec(&self) -> MethodSpec {
            MethodSpec {
                lifetime: Lifetime::Background,
                ..MethodSpec::new("events.listen", Effect::Read)
            }
        }

        fn target(_input: &Value) -> Option<&PageTarget> {
            None
        }

        fn call(
            &self,
            _op: &OpCtx<Self>,
            _input: Value,
        ) -> impl Future<Output = Result<Value, LeafError>> {
            future::ready(Ok(Value::Null))
        }
    }
    on_neo_runtime(async {
        let mut rig = TestRig::new().await?;
        let page = rig.owner_tab("https://listeners.example/").await?;
        let mut registry = RegistryBuilder::default();
        registry.define(Listen)?;
        rig.dispatcher = Arc::new(Dispatcher::new(
            registry.build(),
            Vec::new(),
            rig.sink.clone(),
            Arc::clone(&rig.link),
            Arc::clone(&rig.tabs),
            Observer::unrecorded(),
        ));
        let (run, _guard) = rig.run(BUDGET, None)?;
        let script = Script {
            code: "page.on('dialog', () => {});\ncontext.on('pageload', () => {});\nawait new Promise(resolve => setTimeout(resolve, 10));\nreturn 1;".into(),
            page: Some(page), pages: Vec::new(), observed: None,
        };
        assert_eq!(
            returned(run_script(&run, &rig.dispatcher, script).await)?,
            json!(1)
        );
        rig.sink.flush().await?;
        let detail = rig.store.run(run.id()).await?.ok_or("recorded run")?;
        let events: Vec<_> = detail
            .operations
            .iter()
            .filter(|op| op.name.starts_with("events."))
            .collect();
        assert!(
            !events.is_empty(),
            "registration starts the prelude's event work"
        );
        let mut lines = events
            .iter()
            .filter(|op| op.name == "events.listen")
            .filter_map(|op| op.site.map(|site| site.line))
            .collect::<Vec<_>>();
        lines.sort_unstable();
        assert_eq!(lines, vec![1, 2]);
        assert!(
            events
                .iter()
                .filter(|op| op.name == "events.next")
                .all(|op| op.is_internal())
        );
        Ok(())
    })
}

/// Contract doubles for operation boundaries outside the runtime. These tests keep the real
/// QuickJS preludes, dispatcher and trace writer while observing decoded input.
struct TaskOp<I> {
    name: &'static str,
    effect: Effect,
    answer: fn(I) -> Result<Value, LeafError>,
}

impl<I: DeserializeOwned + Send + 'static> Method for TaskOp<I> {
    type Input = I;
    type Output = Value;

    fn spec(&self) -> MethodSpec {
        MethodSpec::new(self.name, self.effect)
    }

    fn target(_input: &I) -> Option<&PageTarget> {
        None
    }

    fn call(
        &self,
        _op: &OpCtx<Self>,
        input: I,
    ) -> impl Future<Output = Result<Value, LeafError>> + Send {
        future::ready((self.answer)(input))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateTaskInput {
    name: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TaskLookupInput {
    id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TaskInput {
    task: String,
}

async fn task_rig() -> Result<TestRig, TestError> {
    let mut rig = TestRig::new().await?;
    let mut registry = RegistryBuilder::default();
    registry.define(TaskOp {
        name: "neo.createTask",
        effect: Effect::Read,
        answer: |input: CreateTaskInput| {
            Ok(json!({ "id": if input.name.is_some() { "research" } else { "empty" }, "pages": [] }))
        },
    })?;
    registry.define(TaskOp {
        name: "neo.task",
        effect: Effect::Read,
        answer: |input: TaskLookupInput| {
            if input.id == "missing" {
                return Err(LeafError::definite(OperationError::script(
                    ErrorCode::TASK_NOT_FOUND,
                    "no task `missing` is open in Neo",
                )));
            }
            let pages = if input.id == "empty" {
                json!([])
            } else {
                json!([{ "$neo": "page", "tab": 102 }, { "$neo": "page", "tab": 101 }])
            };
            Ok(json!({ "id": input.id, "pages": pages }))
        },
    })?;
    registry.define(TaskOp {
        name: "task.newPage",
        effect: Effect::Write,
        answer: |input: TaskInput| {
            assert_eq!(input.task, "research", "the task handle sends its own id");
            Ok(json!({ "page": { "$neo": "page", "tab": 103 }, "url": "about:blank" }))
        },
    })?;
    registry.define(TaskOp {
        name: "task.close",
        effect: Effect::Write,
        answer: |input: TaskInput| {
            if input.task == "blocked" {
                return Err(LeafError::definite(OperationError::script(
                    ErrorCode::METHOD_UNAVAILABLE,
                    "close refused",
                )));
            }
            assert_eq!(input.task, "research", "the task handle sends its own id");
            Ok(json!({ "closed": [102, 101] }))
        },
    })?;
    rig.dispatcher = Arc::new(Dispatcher::new(
        registry.build(),
        Vec::new(),
        rig.sink.clone(),
        Arc::clone(&rig.link),
        Arc::clone(&rig.tabs),
        Observer::unrecorded(),
    ));
    Ok(rig)
}

#[test]
fn neo_creates_tasks_and_reuses_one_handle_per_id() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = task_rig().await?;
        let (run, _guard) = rig.run(BUDGET, None)?;
        let code = r"
            const empty = await neo.createTask();
            const task = await neo.createTask('Research');
            const initial = task.pages();
            const [first, second] = await Promise.all([neo.task(task.id), neo.task(task.id)]);
            let readonly = false;
            try { task.id = 'changed'; } catch (e) { readonly = e instanceof TypeError; }
            return { empty: [empty.id, empty.pages().length], initial, id: task.id,
              type: task.constructor.name, readonly, same: first === task && second === task,
              pages: task.pages().map(p => p.tabId), real: task.page(101).context() === context };
        ";
        assert_eq!(
            returned(run_code(&rig, &run, code).await)?,
            json!({ "empty": ["empty", 0], "initial": [], "id": "research", "type": "Task",
                "readonly": true, "same": true, "pages": [102, 101], "real": true }),
            "server order and shared Page/Task identity survive concurrent lookups"
        );
        rig.sink.flush().await?;
        let detail = rig.store.run(run.id()).await?.ok_or("recorded task run")?;
        // The script's own calls: Neo's own reads of the task's tabs, first seen in these
        // replies, are left out (`OperationRow::is_internal`).
        let calls: Vec<_> = detail
            .operations
            .iter()
            .filter(|op| !op.is_internal())
            .map(|op| (&op.name, &op.args))
            .collect();
        assert_eq!(
            serde_json::to_value(calls)?,
            json!([
                ["neo.createTask", {}], ["neo.createTask", { "name": "Research" }],
                ["neo.task", { "id": "research" }], ["neo.task", { "id": "research" }]
            ]),
            "each wrapper submits exactly its contracted input"
        );
        Ok(())
    })
}

#[test]
fn task_pages_include_new_pages_and_popup_facts_but_not_closed_pages() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = task_rig().await?;
        // Feed ownership at the Page cache seam; TS tests cover init/reply/result fact decoding.
        let code = r"
            context._pageFor({ tab: 101, taskId: 'research' });
            context._pageFor({ tab: 102, taskId: 'research' });
            const task = await neo.task('research');
            const first = task.pages().map(p => p.tabId);
            task.pages().pop();
            const popup = context._pageFor({ tab: 104, taskId: task.id });
            context._pageFor({ tab: 999, taskId: 'someone-else' });
            const page = await task.newPage();
            const added = task.pages().map(p => p.tabId);
            await neo.task('research');
            const refreshed = task.pages().map(p => p.tabId);
            context._pageFor({ tab: 101, closed: true }, { seq: 100, events: 0 });
            return { first, added, refreshed, afterClose: task.pages().map(p => p.tabId),
              newPage: task.page(103) === page, popup: task.page(104) === popup,
              shared: page === context.pages().find(p => p.tabId === 103) };
        ";
        assert_eq!(
            returned(script(&rig, code).await?)?,
            json!({
                "first": [102, 101], "added": [102, 101, 104, 103],
                "refreshed": [102, 101, 104, 103], "afterClose": [102, 104, 103],
                "newPage": true, "popup": true, "shared": true
            }),
            "already known popups precede later newPage additions"
        );
        Ok(())
    })
}

#[test]
fn a_missing_task_page_is_a_recorded_script_refusal_with_available_ids() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = task_rig().await?;
        let caught = returned(script(&rig, r"
            const task = await neo.task('research');
            try { task.page(999); } catch (error) { return { neo: error instanceof NeoError, error }; }
        ").await?)?;
        assert_eq!(
            caught["neo"], true,
            "sync refusals use the bootstrap's NeoError"
        );
        assert_eq!(caught["error"]["code"], "task_page_missing");
        assert_eq!(caught["error"]["owner"], "script");
        let (run, _guard) = rig.run(BUDGET, None)?;
        let end = run_code(
            &rig,
            &run,
            "const task = await neo.task('research');\ntask.page(999);",
        )
        .await;
        let ScriptOutcome::OperationFailed(failure) = end.outcome else {
            return Err(format!("expected a recorded task refusal, got {:?}", end.outcome).into());
        };
        assert_eq!(failure.error.code(), ErrorCode::TASK_PAGE_MISSING);
        assert_eq!(failure.error.owner(), ErrorOwner::Script);
        assert_eq!(failure.delivery, Delivery::NotSent);
        assert_eq!(
            failure.error.message(),
            "task research has no tab 999; its open tab ids: 102, 101"
        );
        rig.sink.flush().await?;
        let row = rig
            .store
            .operation(failure.operation)
            .await?
            .ok_or("recorded refusal")?;
        assert_eq!(row.name, "task.page");
        assert_eq!(
            row.site.map(|site| site.line),
            Some(2),
            "refusal sites count the agent's lines"
        );
        Ok(())
    })
}

#[test]
fn closing_a_task_empties_its_pages_and_refuses_further_methods() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = task_rig().await?;
        let code = r"
            const task = await neo.task('research');
            const closed = await task.close();
            context._pageFor({ tab: 104, taskId: task.id });
            const errors = [];
            for (const call of [() => task.page(102), () => task.newPage(), () => task.close()]) {
              try { await call(); } catch (e) { errors.push([e instanceof NeoError, e.code, e.owner, e.message.includes('context.pages()')]); }
            }
            return { id: task.id, pages: task.pages(), void: closed === undefined, errors };
        ";
        assert_eq!(
            returned(script(&rig, code).await?)?,
            json!({
                "id": "research", "pages": [], "void": true,
                "errors": [[true, "task_not_found", "script", true], [true, "task_not_found", "script", true],
                    [true, "task_not_found", "script", true]]
            }),
            "closing is final for the cached handle, including late facts"
        );
        Ok(())
    })
}

#[test]
fn a_refused_close_keeps_the_task_usable_and_unknown_tasks_keep_the_server_error()
-> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = task_rig().await?;
        let code = r"
            const task = await neo.task('blocked');
            let refused;
            try { await task.close(); } catch (e) { refused = e.message; }
            let missing;
            try { await neo.task('missing'); } catch (e) {
              missing = [e instanceof NeoError, e.code, e.owner];
            }
            return { refused, pages: task.pages().map(p => p.tabId), tab: task.page(101).tabId, missing };
        ";
        assert_eq!(
            returned(script(&rig, code).await?)?,
            json!({
                "refused": "close refused", "pages": [102, 101], "tab": 101,
                "missing": [true, "task_not_found", "script"]
            }),
            "a failed op does not mark the Task handle closed"
        );
        Ok(())
    })
}

#[test]
fn a_built_in_page_landing_on_a_task_tab_is_listed_once() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = task_rig().await?;
        // The task's reply revived tab 101 first; then the lazy `page` resolves to it (the
        // task's last tab) and becomes the context's entry. A customer saw it listed twice.
        let code = r"
            context._pageFor({ tab: 101, taskId: 'research' });
            context._pageFor({ tab: 102, taskId: 'research' });
            const task = await neo.task('research');
            const revived = task.page(101);
            context._applyReply({ pages: [{ tab: 101, taskId: 'research' }],
              defaultPage: { tab: 101 }, observed: null });
            const after = task.pages().map(p => p.tabId);
            const builtIn = task.page(101) === page && revived !== page;
            context._pageFor({ tab: 101, closed: true }, { seq: 100, events: 0 });
            return { after, builtIn, afterClose: task.pages().map(p => p.tabId) };
        ";
        assert_eq!(
            returned(script(&rig, code).await?)?,
            json!({ "after": [102, 101], "builtIn": true, "afterClose": [102] }),
            "one entry per tab, the context's current Page, and its close is seen"
        );
        Ok(())
    })
}

#[test]
fn context_pages_returns_shared_pages_with_task_ids_from_facts() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = task_rig().await?;
        let code = r"
            context._pageFor({ tab: 101, taskId: 'research' });
            context._pageFor({ tab: 102, taskId: 'research' });
            context._pageFor({ tab: 201, taskId: null });
            const tabs = context.pages();
            return { ids: tabs.map(p => [p.tabId, p.taskId]),
              shared: tabs.every(p => context.pages().includes(p)) };
        ";
        assert_eq!(
            returned(script(&rig, code).await?)?,
            json!({
                "ids": [[101, "research"], [102, "research"], [201, null]], "shared": true
            }),
            "context pages retain their shared identity and ownership"
        );
        Ok(())
    })
}

#[test]
fn removed_tab_listing_is_absent_and_its_operation_is_unknown() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let code = r"
            let error;
            try { await __neo.invoke(['neo', 'tabs'].join('.'), {}); }
            catch (caught) { error = { code: caught.code, owner: caught.owner }; }
            return { type: typeof neo['tabs'], error };
        ";
        assert_eq!(
            returned(script(&rig, code).await?)?,
            json!({ "type": "undefined", "error": { "code": "method_unavailable", "owner": "script" } })
        );
        Ok(())
    })
}

/// A return is bounded before serde or persistence sees it. A deeper value remains available
/// as text, so this changes ownership of the failure without admitting new stored shapes.
#[test]
fn returned_values_keep_the_126_level_limit_with_script_owned_depth_errors() -> Result<(), TestError>
{
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        for shape in ["array", "object"] {
            for depth in [125, 126, 127, 128] {
                let wrap = if shape == "array" {
                    "[value]"
                } else {
                    "({ down: value })"
                };
                let code = format!(
                    "let value = 'bottom'; for (let i = 0; i < {depth}; i++) value = {wrap}; return value;"
                );
                let end = script(&rig, &code).await?;
                if depth <= 126 {
                    let value = returned(end)?;
                    let mut node = &value;
                    let mut observed = 0;
                    while let Some(child) = match node {
                        Value::Array(items) => items.first(),
                        Value::Object(fields) => fields.get("down"),
                        _ => None,
                    } {
                        node = child;
                        observed += 1;
                    }
                    assert_eq!(observed, depth, "{shape}");
                    assert_eq!(node, &json!("bottom"));
                } else {
                    let error = failed(end)?;
                    assert_eq!(error.owner(), ErrorOwner::Script);
                    assert_eq!(error.code(), ErrorCode::RESULT_TOO_LARGE);
                    assert!(error.message().contains(&format!("{depth} levels deep")));
                    assert!(error.message().contains("at most 126"));
                    assert!(error.message().contains("JSON.stringify"));
                }
            }
        }
        let value = returned(script(&rig, "let value = 'bottom'; for(let i=0;i<260;i++)value=[value];return JSON.stringify(value);").await?)?;
        assert!(
            value
                .as_str()
                .is_some_and(|s| s.starts_with("[[[[") && s.contains("bottom"))
        );
        Ok(())
    })
}

async fn next_realm(pool: &RealmPool) -> Result<run_script::PrimedRealm, TestError> {
    within(Duration::from_secs(10), async {
        loop {
            if let Some(realm) = pool.take() {
                break realm;
            }
            time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
}

#[test]
fn pre_warmed_realms_are_fresh_and_carry_the_preludes() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let pool = RealmPool::new();
        pool.warm();
        let first = next_realm(&pool).await?;
        let (run, _guard) = rig.run(BUDGET, None)?;
        let marker = run_script::run_script_with_realm(
            &run,
            &rig.dispatcher,
            Script {
                code: "globalThis.__pool_marker = 42; return [__pool_marker, typeof URL,\
                       __neo.parameters().includes('page'), typeof neo];"
                    .to_owned(),
                page: None,
                pages: Vec::new(),
                observed: None,
            },
            Some(first),
        )
        .await;
        assert_eq!(returned(marker)?, json!([42, "function", true, "object"]));
        let second = next_realm(&pool).await?;
        let (run, _guard) = rig.run(BUDGET, None)?;
        let fresh = run_script::run_script_with_realm(
            &run,
            &rig.dispatcher,
            Script {
                code: "return [typeof globalThis.__pool_marker, typeof URL,\
                       __neo.parameters().includes('page'), typeof neo];"
                    .to_owned(),
                page: None,
                pages: Vec::new(),
                observed: None,
            },
            Some(second),
        )
        .await;
        assert_eq!(
            returned(fresh)?,
            json!(["undefined", "function", true, "object"])
        );
        Ok(())
    })
}

#[test]
fn unwarmed_pool_offers_no_realm_and_starts_no_builders() -> Result<(), TestError> {
    on_neo_runtime(async {
        let pool = RealmPool::new();
        assert!(pool.take().is_none());
        time::sleep(Duration::from_millis(80)).await;
        assert!(
            pool.take().is_none(),
            "an unwarmed pool never builds realms on its own"
        );
        Ok(())
    })
}

#[test]
#[ignore = "timing benchmark; run with --ignored --nocapture"]
fn runtime_overhead_benchmark() -> Result<(), TestError> {
    on_neo_runtime(async {
        use std::time::Instant;
        let rig = TestRig::new().await?;
        // warm
        let _ = script(&rig, "return 1").await?;
        let iters = 10;
        let t0 = Instant::now();
        for _ in 0..iters {
            let (run, _guard) = rig.run(BUDGET, None)?;
            let end = run_code(&rig, &run, "return 1").await;
            let _ = returned(end)?;
        }
        let total = t0.elapsed();
        eprintln!("BENCH run_script('return 1') avg: {:?}", total / iters);

        // phase timing inside a fresh realm
        let src_files = [
            ("web_globals", include_str!("js/web_globals.js")),
            ("abort_globals", include_str!("js/abort_globals.js")),
            ("bootstrap", include_str!("js/bootstrap.js")),
            ("playwright_prelude", crate::builtins::PLAYWRIGHT_PRELUDE),
            ("neo_prelude", include_str!("js/neo_prelude.js")),
        ];
        let t1 = Instant::now();
        let mut phase = [Duration::ZERO; 6];
        let mut realm_memory = 0;
        for _ in 0..iters {
            let rt = AsyncRuntime::new()?;
            let ctx = AsyncContext::full(&rt).await?;
            let times: Vec<Duration> = ctx
                .async_with(async |ctx| {
                    let mut times = Vec::new();
                    let t = Instant::now();
                    install_web_globals(&ctx, Defaults::JS_MEMORY_BYTES)?;
                    times.push(t.elapsed());
                    for (_, source) in src_files {
                        let t = Instant::now();
                        let _ = ctx.eval::<(), _>(source)?;
                        times.push(t.elapsed());
                    }
                    Ok::<_, rquickjs::Error>(times)
                })
                .await?;
            realm_memory = rt.memory_usage().await.malloc_size;
            for (i, d) in times.into_iter().enumerate() {
                phase[i] += d;
            }
            drop(ctx);
            drop(rt);
        }
        eprintln!(
            "BENCH fresh realm eval all files avg: {:?}",
            t1.elapsed() / iters
        );
        eprintln!("BENCH primed realm malloc_size: {realm_memory} bytes");
        for (i, name) in [
            "install_web_globals(web+abort)",
            "web_globals_again",
            "abort_globals_again",
            "bootstrap",
            "playwright_prelude",
            "neo_prelude",
        ]
        .iter()
        .enumerate()
        {
            eprintln!("  phase {i} {name}: {:?}", phase[i] / iters);
        }

        let t2 = Instant::now();
        for _ in 0..iters {
            let rt = AsyncRuntime::new()?;
            drop(rt);
        }
        eprintln!("BENCH AsyncRuntime::new avg: {:?}", t2.elapsed() / iters);

        let t3 = Instant::now();
        for _ in 0..iters {
            let rt = AsyncRuntime::new()?;
            let ctx = AsyncContext::full(&rt).await?;
            ctx.async_with(async |ctx| {
                let _ = ctx.eval::<(), _>("1");
                Ok::<(), rquickjs::Error>(())
            })
            .await?;
            drop(ctx);
            drop(rt);
        }
        eprintln!(
            "BENCH AsyncRuntime+AsyncContext avg: {:?}",
            t3.elapsed() / iters
        );

        let primed_start = Instant::now();
        match run_script::build_primed_realm().await {
            Ok(primed) => {
                eprintln!("BENCH build_primed_realm ok: {:?}", primed_start.elapsed());
                drop(primed);
            }
            Err(error) => eprintln!("BENCH build_primed_realm ERR: {error}"),
        }
        let service = rig.run_service(Duration::from_secs(30));
        service.warm_realms();
        time::sleep(Duration::from_millis(200)).await;
        let t4 = Instant::now();
        for _ in 0..iters {
            let request = crate::run::RunRequest {
                #[cfg(feature = "hosted-run")]
                host: None,
                code: "return 1".to_owned(),
                timeout: crate::run::RunTimeout::from_millis(None)?,
                meta: crate::run::RunMeta::default(),
            };
            let reply = service.run(request).await;
            assert!(reply.error.is_none(), "{reply:?}");
        }
        eprintln!(
            "BENCH RunService.run('return 1') warm pool tight loop avg: {:?}",
            t4.elapsed() / iters
        );

        let mut spaced_total = Duration::ZERO;
        for _ in 0..3 {
            time::sleep(Duration::from_millis(200)).await;
            let request = crate::run::RunRequest {
                #[cfg(feature = "hosted-run")]
                host: None,
                code: "return 1".to_owned(),
                timeout: crate::run::RunTimeout::from_millis(None)?,
                meta: crate::run::RunMeta::default(),
            };
            let start = Instant::now();
            let reply = service.run(request).await;
            spaced_total += start.elapsed();
            assert!(reply.error.is_none(), "{reply:?}");
        }
        eprintln!(
            "BENCH RunService.run('return 1') spaced (ready realm) avg: {:?}",
            spaced_total / 3
        );

        let cold_service = rig.run_service(Duration::from_secs(30));
        let cold_start = Instant::now();
        {
            let request = crate::run::RunRequest {
                #[cfg(feature = "hosted-run")]
                host: None,
                code: "return 1".to_owned(),
                timeout: crate::run::RunTimeout::from_millis(None)?,
                meta: crate::run::RunMeta::default(),
            };
            let reply = cold_service.run(request).await;
            assert!(reply.error.is_none(), "{reply:?}");
        }
        eprintln!(
            "BENCH RunService.run first call (cold pool) latency: {:?}",
            cold_start.elapsed()
        );

        let t5 = Instant::now();
        for _ in 0..iters {
            let request = crate::run::RunRequest {
                #[cfg(feature = "hosted-run")]
                host: None,
                code: "return 1".to_owned(),
                timeout: crate::run::RunTimeout::from_millis(None)?,
                meta: crate::run::RunMeta::default(),
            };
            let reply = service.run(request).await;
            assert!(reply.error.is_none(), "{reply:?}");
            rig.sink
                .flush()
                .await
                .map_err(|e| Box::new(e) as TestError)?;
            let _ = rig
                .store
                .summary_operations(&[reply.id], neo_trace::OperationFilter::Script)
                .await
                .map_err(|e| Box::new(e) as TestError)?;
        }
        eprintln!(
            "BENCH RunService.run+flush+ops avg: {:?}",
            t5.elapsed() / iters
        );
        let t6 = Instant::now();
        for _ in 0..iters {
            rig.sink
                .flush()
                .await
                .map_err(|e| Box::new(e) as TestError)?;
        }
        eprintln!("BENCH flush alone avg: {:?}", t6.elapsed() / iters);
        Ok(())
    })
}

/// Parallel `run` bursts on the fake browser, plus the primed-realm script floor and per-op
/// bridge cost. Run pinned on the VPS: `--ignored --nocapture --test-threads=1`.
#[test]
#[ignore = "timing benchmark; run with --ignored --nocapture"]
fn runtime_parallel_benchmark() -> Result<(), TestError> {
    on_neo_runtime(async {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::sync::Semaphore;

        let request = || -> Result<crate::run::RunRequest, TestError> {
            Ok(crate::run::RunRequest {
                #[cfg(feature = "hosted-run")]
                host: None,
                code: "return 1".to_owned(),
                timeout: crate::run::RunTimeout::from_millis(None)?,
                meta: crate::run::RunMeta::default(),
            })
        };

        // Direct primed-realm script floor: realms are built before timing so only one
        // script evaluation is measured.
        let rig = TestRig::new().await?;
        let iters = 8;
        let mut realms = Vec::with_capacity(iters);
        for _ in 0..iters {
            realms.push(
                run_script::build_primed_realm()
                    .await
                    .map_err(std::io::Error::other)?,
            );
        }
        let runs: Vec<_> = (0..iters)
            .map(|_| rig.run(BUDGET, None))
            .collect::<Result<_, _>>()?;
        let t0 = Instant::now();
        for ((run, _guard), primed) in runs.into_iter().zip(realms) {
            let end = run_script::run_script_with_realm(
                &run,
                &rig.dispatcher,
                Script {
                    code: "return 1".to_owned(),
                    page: None,
                    pages: Vec::new(),
                    observed: None,
                },
                Some(primed),
            )
            .await;
            let _ = returned(end)?;
        }
        eprintln!(
            "BENCH primed realm script 'return 1' avg: {:?}",
            t0.elapsed() / u32::try_from(iters).unwrap_or(1)
        );

        let op_code =
            "for (let i = 0; i < 20; i++) await __neo.invoke('test.echo', { i });\nreturn 1;";
        let mut realms = Vec::with_capacity(iters);
        for _ in 0..iters {
            realms.push(
                run_script::build_primed_realm()
                    .await
                    .map_err(std::io::Error::other)?,
            );
        }
        let runs: Vec<_> = (0..iters)
            .map(|_| rig.run(BUDGET, None))
            .collect::<Result<_, _>>()?;
        let t1 = Instant::now();
        for ((run, _guard), primed) in runs.into_iter().zip(realms) {
            let end = run_script::run_script_with_realm(
                &run,
                &rig.dispatcher,
                Script {
                    code: op_code.to_owned(),
                    page: None,
                    pages: Vec::new(),
                    observed: None,
                },
                Some(primed),
            )
            .await;
            let _ = returned(end)?;
        }
        eprintln!(
            "BENCH primed realm script 20x test.echo avg: {:?}",
            t1.elapsed() / u32::try_from(iters).unwrap_or(1)
        );

        // Sequential loop vs `neo.parallel` over six branches that each sleep 30 ms.
        let sequential = "const branches = Array.from({ length: 6 }, (_, i) => async () => {\n  await new Promise((resolve) => setTimeout(resolve, 30));\n  return i;\n});\nfor (const branch of branches) await branch();\nreturn 1;";
        let parallel = "const out = await neo.parallel(Array.from({ length: 6 }, (_, i) => async () => {\n  await new Promise((resolve) => setTimeout(resolve, 30));\n  return i;\n}), { isolate: false });\nreturn out.ok ? 1 : 0;";
        for (label, code) in [
            ("sequential loop 6x30ms", sequential),
            ("neo.parallel 6x30ms concurrency=4", parallel),
        ] {
            let mut total = Duration::ZERO;
            let trials = 3u32;
            for _ in 0..trials {
                let primed = run_script::build_primed_realm()
                    .await
                    .map_err(std::io::Error::other)?;
                let (run, _guard) = rig.run(BUDGET, None)?;
                let start = Instant::now();
                let end = run_script::run_script_with_realm(
                    &run,
                    &rig.dispatcher,
                    Script {
                        code: code.to_owned(),
                        page: None,
                        pages: Vec::new(),
                        observed: None,
                    },
                    Some(primed),
                )
                .await;
                total += start.elapsed();
                let _ = returned(end)?;
            }
            eprintln!("BENCH macro {label} avg: {:?}", total / trials);
        }

        let service = rig.run_service(Duration::from_secs(30));
        service.warm_realms();
        // Single call floor with a ready realm.
        let mut single = Duration::ZERO;
        for _ in 0..5 {
            time::sleep(Duration::from_millis(250)).await;
            let start = Instant::now();
            let reply = service.run(request()?).await;
            assert!(reply.error.is_none(), "{reply:?}");
            single += start.elapsed();
        }
        eprintln!(
            "BENCH RunService.run('return 1') single ready avg: {:?}",
            single / 5
        );

        for burst in [2usize, 4, 8, 16] {
            let mut walls = Vec::new();
            for trial in 0..3 {
                // Let the pool refill to its target between trials.
                time::sleep(Duration::from_millis(if burst <= 2 { 180 } else { 350 })).await;
                let gate = Arc::new(Semaphore::new(0));
                let ready = Arc::new(AtomicUsize::new(0));
                let mut handles = Vec::with_capacity(burst);
                for _ in 0..burst {
                    let service = Arc::clone(&service);
                    let gate = Arc::clone(&gate);
                    let ready = Arc::clone(&ready);
                    handles.push(tokio::spawn(async move {
                        ready.fetch_add(1, Ordering::Release);
                        let permit = gate.acquire().await.map_err(std::io::Error::other)?;
                        permit.forget();
                        let reply = service
                            .run(crate::run::RunRequest {
                                #[cfg(feature = "hosted-run")]
                                host: None,
                                code: "return 1".to_owned(),
                                timeout: crate::run::RunTimeout::from_millis(None)?,
                                meta: crate::run::RunMeta::default(),
                            })
                            .await;
                        Ok::<bool, TestError>(reply.error.is_none())
                    }));
                }
                // Park every task on the gate first, then time from gate release to the last
                // reply so the timer starts before any run begins.
                while ready.load(Ordering::Acquire) < burst {
                    time::sleep(Duration::from_millis(1)).await;
                }
                let start = Instant::now();
                gate.add_permits(burst);
                for handle in handles {
                    assert!(handle.await??);
                }
                let wall = start.elapsed();
                walls.push(wall);
                eprintln!("BENCH burst={burst} trial={trial} wall: {wall:?}");
            }
            let total: Duration = walls.iter().sum();
            eprintln!(
                "BENCH burst={burst} avg wall: {:?}",
                total / u32::try_from(walls.len()).unwrap_or(1)
            );
        }
        Ok(())
    })
}

/// Waits for a warmed test pool to settle at `target` ready realms with no builder running.
async fn wait_pool_ready(pool: &RealmPool, target: usize) -> Result<(), TestError> {
    within(Duration::from_secs(15), async {
        loop {
            let (ready, building, _, _) = pool.state_for_test();
            if ready == target && building == 0 {
                break;
            }
            time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await?;
    Ok(())
}

#[test]
fn default_pool_build_capacity_tracks_available_cpus() {
    let cpus = std::thread::available_parallelism().map_or(2, std::num::NonZeroUsize::get);
    let capacity = cpus.clamp(1, 8);
    let background = capacity.saturating_sub(1).max(1);
    let pool = RealmPool::new();
    assert_eq!(
        pool.build_capacity_for_test(),
        (background, capacity),
        "realm builds must scale with the CPUs the process may use, not a fraction of them"
    );
}

#[test]
fn warmed_pool_replenishes_and_grows_to_concurrent_demand() -> Result<(), TestError> {
    on_neo_runtime(async {
        let pool = RealmPool::with_target_for_test(2, 2);
        pool.warm();
        wait_pool_ready(&pool, 2).await?;

        // Two ready realms for two active runs; the third run raises demand to three.
        let first = pool.lease().ok_or("warmed pool gives a lease")?;
        let second = pool.lease().ok_or("warmed pool gives a lease")?;
        let third = pool.lease().ok_or("warmed pool gives a lease")?;
        let (_, _, target, active) = pool.state_for_test();
        assert_eq!(active, 3);
        assert_eq!(target, 3, "concurrent demand grows the target");
        drop((first, second, third));
        wait_pool_ready(&pool, 3).await?;

        // A larger burst grows the target only up to the hard cap.
        let mut leases = Vec::new();
        for _ in 0..10 {
            leases.push(pool.lease().ok_or("warmed pool gives a lease")?);
        }
        let (_, _, target, active) = pool.state_for_test();
        assert_eq!(active, 10);
        assert_eq!(target, 8, "hard cap is eight ready realms");
        drop(leases);
        wait_pool_ready(&pool, 8).await?;
        assert_eq!(pool.state_for_test(), (8, 0, 8, 0));
        Ok(())
    })
}

#[test]
fn burst_of_pooled_runs_gets_fresh_realms_in_parallel() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let pool = RealmPool::with_target_for_test(4, 2);
        pool.warm();
        wait_pool_ready(&pool, 4).await?;
        let runs: Vec<_> = (0..4)
            .map(|_| rig.run(BUDGET, None))
            .collect::<Result<_, _>>()?;
        let script_for = |marker: u64| Script {
            code: format!(
                "globalThis.__parallel_marker = {marker};\
                 await new Promise((resolve) => setTimeout(resolve, 5));\
                 return globalThis.__parallel_marker;"
            ),
            page: None,
            pages: Vec::new(),
            observed: None,
        };
        let (a, b, c, d) = tokio::join!(
            run_script_with_pool(&pool, &runs[0].0, &rig.dispatcher, script_for(1)),
            run_script_with_pool(&pool, &runs[1].0, &rig.dispatcher, script_for(2)),
            run_script_with_pool(&pool, &runs[2].0, &rig.dispatcher, script_for(3)),
            run_script_with_pool(&pool, &runs[3].0, &rig.dispatcher, script_for(4)),
        );
        assert_eq!(returned(a)?, json!(1));
        assert_eq!(returned(b)?, json!(2));
        assert_eq!(returned(c)?, json!(3));
        assert_eq!(returned(d)?, json!(4));
        Ok(())
    })
}

#[test]
fn parallel_macro_runs_isolated_branches_with_ordered_results() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let code = r#"
            const out = await neo.parallel([
              async ({ page, task }) => {
                await __neo.invoke('test.touch', { page });
                return { tab: page.tabId, task: task.id, owner: page.taskId };
              },
              'await __neo.invoke("test.touch", { page }); return { tab: page.tabId, task: task.id, owner: page.taskId };',
              async () => { throw new Error('branch boom'); },
            ]);
            return {
              ok: out.ok, total: out.total, failed: out.failed,
              results: out.results.map((r) =>
                r.ok
                  ? { ok: true, tab: r.value.tab, task: r.value.task,
                      owner: r.value.owner, taskId: r.taskId, tabId: r.tabId }
                  : { ok: false, index: r.index, error: r.error }),
            };
        "#;
        let value = returned(script(&rig, code).await?)?;
        assert_eq!(value["ok"], json!(false));
        assert_eq!(value["total"], json!(3));
        assert_eq!(value["failed"], json!(1));
        let results = value["results"].as_array().ok_or("results array")?;
        assert_eq!(results.len(), 3);
        for index in [0usize, 1] {
            assert_eq!(results[index]["ok"], json!(true));
            assert_eq!(results[index]["task"], results[index]["taskId"]);
            assert_eq!(results[index]["owner"], results[index]["task"]);
            assert_eq!(results[index]["tab"], results[index]["tabId"]);
        }
        assert_ne!(results[0]["taskId"], results[1]["taskId"]);
        assert_ne!(results[0]["tabId"], results[1]["tabId"]);
        assert_eq!(results[2]["ok"], json!(false));
        assert_eq!(results[2]["index"], json!(2));
        assert!(
            results[2]["error"]
                .as_str()
                .is_some_and(|error| error.contains("branch boom"))
        );
        Ok(())
    })
}
