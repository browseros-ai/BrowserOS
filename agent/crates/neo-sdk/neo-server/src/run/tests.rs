//! The run lifecycle end to end: the run service over the real dispatcher and runtime on the
//! fake browser, with the trace store read back. Covers `requestId` admission (replay, join,
//! duplicates, per-task scope, an unreadable store), orphan grace, teardown, the panic
//! boundary, the door's text clips, and the task's page: its own tab, kept by its own acts
//! only, and across a restart.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use browseros_core::TabId;
use neo_telemetry::PressureState;
use neo_trace::{
    BlobId, Delivery, DiagnosticCode, EpochMillis, ErrorOwner, OperationId, Outcome, RequestId,
    RunAccess, RunEnded, RunId, RunQuery, RunStarted, RunStatus, RunSummary, RunTabsScope, TaskId,
    WriterConfig,
};
use serde_json::{Value, json};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePool};
use tokio::runtime::Handle;
use tokio::{fs, task, time};

use super::request_ledger::{Admission, LedgerLimits};
use super::run_reply::{ReplyDelivery, ReplyEffects, ReplyStatus};
use super::{
    ReplyError, RequestLedger, RunHandle, RunMeta, RunReply, RunRequest, RunService, RunStage,
    RunTimeout,
};
use crate::browser::{RunTarget, TabsScope, TaskPage};
use crate::config::{Defaults, MemoryConfig, MemoryPolicy, ReplayBudgetConfig, ReplayBudgetMode};
use crate::dispatch::{ErrorCode, OperationError, TEXT_CHARS, TaskKind};
use crate::test_rig::{ManualClock, TestError, TestRig, on_neo_runtime, within};

mod telemetry;

/// Long enough that only the tests about orphans ever see it run out.
const GRACE: Duration = Duration::from_secs(30);

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "the real builtin, runtime wire and stored trace must share one remembered-crash fixture"
)]
fn target_crashed_real_page_op_precedes_failed_native_refresh_on_the_wire() -> Result<(), TestError>
{
    use browseros_cdp::CdpError;
    use neo_playwright::FileAccess;

    use crate::builtins::{self, PlaywrightFacade};
    use crate::dispatch::{Dispatcher, Observer, RegistryBuilder};
    use crate::test_rig::Gate;

    on_neo_runtime(async {
        for failure in [
            CdpError::Timeout {
                method: "native tab refresh".to_owned(),
            },
            CdpError::ConnectionLost,
        ] {
            let mut rig = TestRig::new().await?;
            let page = rig.owner_tab("https://example.test/").await?;
            let discovery_before = rig.fake.calls().len();
            let facade = PlaywrightFacade::start(
                Arc::clone(&rig.link),
                false,
                Arc::default(),
                Arc::new(FileAccess::new(Vec::new, Vec::new())),
                None,
            );
            let mut registry = RegistryBuilder::default();
            builtins::builtin_set(
                &mut registry,
                builtins::BuiltinDeps {
                    script_cdp: false,
                    solver: None,
                    jev: None,
                    claims: Arc::default(),
                    settings: rig.settings.clone(),
                    playwright: Arc::clone(&facade),
                },
            )?;
            registry.define(Gate(Arc::clone(&rig.gate)))?;
            rig.dispatcher = Arc::new(Dispatcher::new(
                registry.build(),
                Vec::new(),
                rig.sink.clone(),
                Arc::clone(&rig.link),
                Arc::clone(&rig.tabs),
                Observer::new(Arc::clone(&facade) as _),
            ));
            facade.get().await;
            // The page-registry seed also sends Target.getTargets. Only the live event
            // watcher follows it with a context listing from the same task. Waiting for that
            // pair both identifies its sender and prevents a crash before its subscription.
            let watcher = within(
                CRASH_REFUSAL_WATCHDOG,
                rig.fake.received_matching(|calls| {
                    let calls = &calls[discovery_before..];
                    calls
                        .iter()
                        .filter(|call| call.method == "Target.getTargets")
                        .filter_map(|call| call.task)
                        .find(|sender| {
                            calls.iter().any(|call| {
                                call.method == "Browser.getTabs" && call.task == Some(*sender)
                            })
                        })
                }),
            )
            .await
            .map_err(|error| {
                format!("waiting for crash watcher subscription before {failure}: {error}")
            })??;
            let target = rig
                .link
                .page(page.tab)
                .await
                .ok_or("cached native tab")?
                .target_id;
            assert!(rig.fake.page_event(
                page.tab,
                "Target.targetCrashed",
                json!({ "targetId": target.as_str(), "status": "crashed", "errorCode": 1 }),
            ));
            let service = rig.run_service(GRACE);
            let proof_input = json!({ "page": { "$neo": "page", "tab": page.tab } });
            let proof_code = format!("await __neo.invoke('page.title', {proof_input});");
            // FakeCdp does not number event broadcasts, so its fence cannot prove watcher
            // progress. A real adapter refusal, while native reads still work and the fake
            // emits no crash protocol reply, proves the persistent registry knows the crash.
            within(CRASH_REFUSAL_WATCHDOG, async {
                loop {
                    let observed = service.run(request(&proof_code, RunMeta::default())?).await;
                    if observed.error.as_ref().is_some_and(|error| {
                        error.diagnostic_code == Some(DiagnosticCode::TargetCrashed)
                    }) {
                        break Ok::<(), TestError>(());
                    }
                    task::yield_now().await;
                }
            })
            .await
            .map_err(|error| {
                format!("waiting for remembered-crash registry proof before {failure}: {error}")
            })??;
            // No crash injection or synthetic method is used after this boundary. The next
            // fresh run reaches the production Playwright adapter over QuickJS's real bridge.
            let expect_title = matches!(&failure, CdpError::ConnectionLost);
            let operation = if expect_title {
                "expect.page"
            } else {
                "page.title"
            };
            let public_api = if expect_title {
                "expect.toHaveTitle"
            } else {
                "page.title"
            };
            let input = if expect_title {
                json!({
                    "call": { "api": public_api, "timeoutMs": 5000 },
                    "page": { "$neo": "page", "tab": page.tab },
                    "expression": "to.have.title",
                    "expectedText": [{ "string": "x", "normalizeWhiteSpace": true }],
                    "isNot": false,
                    "matcher": "toHaveTitle",
                    "expectation": "expected",
                    "expected": "Expected: \"x\"",
                })
            } else {
                json!({ "page": { "$neo": "page", "tab": page.tab } })
            };
            let request = request(
                &format!(
                    "await __neo.invoke('test.gate', {{}}); \
                     await __neo.invoke('test.gate', {{}}); \
                     await __neo.invoke('{operation}', {input});"
                ),
                RunMeta::default(),
            )?;
            let pending = task::spawn(async move { service.run(request).await });
            within(CRASH_REFUSAL_WATCHDOG, rig.gate.wait())
                .await
                .map_err(|error| {
                    format!(
                        "waiting for the script after healthy run startup before {failure}: {error}"
                    )
                })?;
            // The first gate proves QuickJS has started after all run-start inventory. The
            // second holds the script while failures are armed; counting the first native
            // listing instead would include later startup reads in the operation's baseline.
            for method in ["Browser.getTabInfo", "Browser.getTabs"] {
                rig.fake.fail(method, failure.clone());
            }
            // The event watcher lists context tabs independently of the refused operation.
            // Counting its task would turn a tick in this window into a false native-refresh
            // failure. Foreground operations have distinct task IDs, so their listings still
            // increment this exact count and expose a misplaced crash guard.
            let count_refresh_tabs = || {
                rig.fake
                    .calls()
                    .iter()
                    .filter(|call| call.method == "Browser.getTabs" && call.task != Some(watcher))
                    .count()
            };
            let before_info = rig.fake.count("Browser.getTabInfo");
            let before_tabs = count_refresh_tabs();
            let before_attach = rig.fake.count("Target.attachToTarget");
            if expect_title {
                // Force a watcher listing into the ConnectionLost window while JS still waits
                // at its second gate. This is background traffic the count must leave out,
                // and cannot be a command sent by the refused operation.
                let calls_before = rig.fake.calls().len();
                within(
                    CRASH_REFUSAL_WATCHDOG,
                    rig.fake.received_matching(|calls| {
                        calls
                            .iter()
                            .skip(calls_before)
                            .any(|call| {
                                call.method == "Browser.getTabs" && call.task == Some(watcher)
                            })
                            .then_some(())
                    }),
                )
                .await
                .map_err(|error| {
                    format!("waiting for a watcher listing while {operation} is gated: {error}")
                })??;
            }
            within(CRASH_REFUSAL_WATCHDOG, rig.gate.wait())
                .await
                .map_err(|error| format!("releasing the script under {failure}: {error}"))?;
            let failed = within(CRASH_REFUSAL_WATCHDOG, pending)
                .await
                .map_err(|error| {
                    format!("awaiting {operation} wire operation under {failure}: {error}")
                })?
                .map_err(|error| {
                    format!("joining {operation} wire operation under {failure}: {error}")
                })?;
            let error = error_of(&failed)?;
            assert_eq!(error.code, "internal_error", "{failure}");
            assert_eq!(error.diagnostic_code, Some(DiagnosticCode::TargetCrashed));
            assert_eq!(error.delivery, Some(ReplyDelivery::NotSent));
            assert!(error.retryable, "unsent real builtin failure: {failure}");
            assert!(
                error.message.starts_with(&format!("{public_api}:")),
                "the error keeps the public API name instead of the shared wire op: {}",
                error.message
            );
            let wire = serde_json::to_value(&*failed)?;
            assert_eq!(wire["error"]["code"], "internal_error");
            assert_eq!(wire["error"]["diagnosticCode"], "target_crashed");
            assert_eq!(wire["error"]["delivery"], "not_sent");
            assert_eq!(
                rig.fake.count("Browser.getTabInfo"),
                before_info,
                "known crash refusal must precede the adapter's URL/file refresh: {failure}"
            );
            assert_eq!(
                count_refresh_tabs(),
                before_tabs,
                "known crash refusal must also precede Core's refresh fallback: {failure}"
            );
            assert_eq!(
                rig.fake.count("Target.attachToTarget"),
                before_attach,
                "the fresh run must not prepare the crashed renderer: {failure}"
            );
            rig.sink.flush().await?;
            let stored = rig.store.run(failed.id).await?.ok_or("stored failed run")?;
            let operation = stored
                .operations
                .iter()
                .find(|recorded| recorded.name == operation)
                .ok_or("the real builtin operation is traced")?;
            assert_eq!(operation.delivery, Some(Delivery::NotSent));
            let stored_error = operation.error.as_ref().ok_or("stored builtin error")?;
            assert_eq!(stored_error.code, "internal_error");
            assert!(
                stored_error.message.starts_with(&format!("{public_api}:")),
                "the trace keeps the same public API context: {}",
                stored_error.message
            );
            assert_eq!(
                stored_error.diagnostic_code,
                Some(DiagnosticCode::TargetCrashed)
            );
        }
        Ok(())
    })
}

#[test]
fn target_crashed_diagnostic_survives_caught_uncaught_and_stored_errors() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let service = rig.run_service(GRACE);
        for (sent, uncertain, delivery, reply_delivery, trace_delivery) in [
            (
                false,
                false,
                "not_sent",
                ReplyDelivery::NotSent,
                Delivery::NotSent,
            ),
            (true, false, "done", ReplyDelivery::Done, Delivery::Done),
            (
                true,
                true,
                "unknown",
                ReplyDelivery::Unknown,
                Delivery::Unknown,
            ),
        ] {
            let input = json!({ "sent": sent, "uncertain": uncertain });
            let code = format!(
                "try {{ await __neo.invoke('test.crashed', {input}); }} \
                 catch (error) {{ return {{ code: error.code, diagnosticCode: error.diagnosticCode, \
                 delivery: error.delivery, retryable: error.retryable }}; }}"
            );
            let caught = service.run(request(&code, RunMeta::default())?).await;
            assert_eq!(caught.status, ReplyStatus::Ok);
            assert_eq!(
                caught.value,
                json!({
                    "code": "internal_error", "diagnosticCode": "target_crashed",
                    "delivery": delivery, "retryable": !sent,
                })
            );

            let failed = service
                .run(request(
                    &format!("await __neo.invoke('test.crashed', {input});"),
                    RunMeta::default(),
                )?)
                .await;
            let error = error_of(&failed)?;
            assert_eq!(error.code, "internal_error");
            assert_eq!(error.diagnostic_code, Some(DiagnosticCode::TargetCrashed));
            assert_eq!(error.delivery, Some(reply_delivery));
            assert_eq!(error.retryable, !sent);
            assert_eq!(
                error.message,
                "The tab's page crashed. Close it with page.close() and open a new page with context.newPage()."
            );

            rig.sink.flush().await?;
            let stored = rig.store.run(failed.id).await?.ok_or("stored failed run")?;
            let run_error = stored.summary.error.as_ref().ok_or("stored run error")?;
            assert_eq!(run_error.code, "internal_error");
            assert_eq!(
                run_error.diagnostic_code,
                Some(DiagnosticCode::TargetCrashed)
            );
            let operation = stored
                .operations
                .iter()
                .find(|operation| operation.name == "test.crashed")
                .ok_or("stored failed op")?;
            assert_eq!(operation.delivery, Some(trace_delivery));
            let stored_error = operation.error.as_ref().ok_or("operation error")?;
            assert_eq!(stored_error.code, "internal_error");
            assert_eq!(
                stored_error.diagnostic_code,
                Some(DiagnosticCode::TargetCrashed)
            );
            assert_eq!(stored_error.retryable, !sent);
        }
        Ok(())
    })
}

fn meta(request: Option<&str>, task: Option<&str>) -> Result<RunMeta, TestError> {
    Ok(RunMeta {
        request_id: request.map(RequestId::parse).transpose()?,
        task_id: task.map(TaskId::parse).transpose()?,
        host_data: None,
        access: None,
        withheld: browseros_core::WithheldFeatures::none(),
        target: RunTarget::Unbound,
        trace: None,
    })
}

fn request(code: &str, meta: RunMeta) -> Result<RunRequest, TestError> {
    Ok(RunRequest {
        #[cfg(feature = "hosted-run")]
        host: None,
        code: code.to_owned(),
        timeout: RunTimeout::from_millis(None)?,
        meta,
    })
}

fn error_of(reply: &RunReply) -> Result<&ReplyError, TestError> {
    reply
        .error
        .as_ref()
        .ok_or_else(|| format!("expected an error, got {reply:?}").into())
}

/// The runs recorded for `request`, once everything sent so far is committed.
async fn runs_of(rig: &TestRig, request: &str) -> Result<Vec<RunSummary>, TestError> {
    rig.sink.flush().await?;
    let query = RunQuery {
        request_id: Some(RequestId::parse(request)?),
        ..RunQuery::default()
    };
    Ok(rig.store.runs(query).await?.items)
}

/// Waits until the run of task `task` has the status `status` in the trace.
async fn until_status(
    rig: &TestRig,
    task: &str,
    status: RunStatus,
) -> Result<RunSummary, TestError> {
    let query = RunQuery {
        task_id: Some(TaskId::parse(task)?),
        ..RunQuery::default()
    };
    within(Duration::from_secs(10), async {
        loop {
            rig.sink.flush().await?;
            if let Some(run) = rig
                .store
                .runs(query.clone())
                .await?
                .items
                .into_iter()
                .next()
                && run.status == status
            {
                return Ok::<_, TestError>(run);
            }
            time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await?
}

/// Runs `sql` on the rig's trace file over a connection of its own.
async fn execute_sql(rig: &TestRig, sql: &'static str) -> Result<(), TestError> {
    let path = rig.dir.path().join("trace.db");
    let runtime = Handle::current();
    // On a blocking thread, as the rig opens the store: sqlx's futures defeat the `Send` proof
    // inside a spawned test body.
    task::spawn_blocking(move || {
        runtime.block_on(async {
            let pool =
                SqlitePool::connect_with(SqliteConnectOptions::new().filename(&path)).await?;
            sqlx::query(sql).execute(&pool).await?;
            pool.close().await;
            Ok::<_, sqlx::Error>(())
        })
    })
    .await??;
    Ok(())
}

/// Makes every commit that carries the start record of a run whose request id begins with
/// `lost-` fail, as a full disk would: the writer rolls the batch back and its records are lost.
async fn lose_lost_starts(rig: &TestRig) -> Result<(), TestError> {
    execute_sql(
        rig,
        "CREATE TRIGGER lose_start BEFORE INSERT ON runs WHEN NEW.request_id LIKE 'lost-%' \
         BEGIN SELECT RAISE(ABORT, 'the disk is full'); END",
    )
    .await
}

/// A replay window the ledger tests can wait out.
const SHORT_WINDOW: Duration = Duration::from_millis(200);

/// Admits one call of `request` on `ledger` alone, as the run service would.
async fn admit(ledger: &Arc<RequestLedger>, request: &str) -> Result<Admission, TestError> {
    let handle = RunHandle::new(RunId::new(), Duration::ZERO, None);
    Ok(ledger
        .admit(&meta(Some(request), None)?, &handle, TabsScope::Task)
        .await)
}

/// After memory expiry, replay proves the asynchronous confirmation has found the stored row.
/// A flush alone cannot prove its later SQL lookup and memory update have finished.
async fn stored_replay(
    ledger: &Arc<RequestLedger>,
    request: &str,
    run: RunId,
) -> Result<(), TestError> {
    loop {
        match admit(ledger, request).await? {
            Admission::Replay(reply) => {
                assert_eq!(reply.id, run);
                return Ok(());
            }
            Admission::Duplicate(duplicate) => assert_eq!(duplicate, run),
            _ => return Err("the completed request must replay once its row is confirmed".into()),
        }
        task::yield_now().await;
    }
}

/// Admits `request` as a new run and ends it the way the run service does: start and end
/// records to the writer, then the reply through the ticket.
async fn run_once(
    rig: &TestRig,
    ledger: &Arc<RequestLedger>,
    request: &str,
) -> Result<Arc<RunReply>, TestError> {
    let handle = RunHandle::new(RunId::new(), Duration::ZERO, None);
    let request_id = RequestId::parse(request)?;
    let Admission::Fresh(ticket) = ledger
        .admit(&meta(Some(request), None)?, &handle, TabsScope::Task)
        .await
    else {
        return Err(format!("{request} is new, so it runs").into());
    };
    rig.sink.run_started(RunStarted {
        id: handle.id(),
        code: "return 1;".to_owned(),
        request_id: Some(request_id.clone()),
        task_id: None,
        host_data: None,
        tabs_scope: RunTabsScope::Browser,
        access: None,
        at: EpochMillis::now(),
    });
    let reply = Arc::new(RunReply {
        blobs: Arc::default(),
        page_states: Arc::default(),
        tasks: Vec::new(),
        id: handle.id(),
        status: ReplyStatus::Ok,
        effects: ReplyEffects::None,
        value: json!(1),
        error: None,
        logs: Vec::new(),
        logs_dropped: 0,
        unknown: Vec::new(),
        not_awaited: Vec::new(),
        tips: Vec::new(),
        tabs_scope: RunTabsScope::Browser,
        access: None,
    });
    let end = reply.trace_end(Some(&request_id));
    rig.sink.run_ended(RunEnded {
        id: handle.id(),
        status: end.status,
        error: end.error,
        result: end.result,
        replay: end.replay,
        at: EpochMillis::now(),
    });
    ticket.finish(Arc::clone(&reply));
    Ok(reply)
}

/// Starts `request` as a caller that can be made to leave, as a dropped connection would.
fn caller(service: &Arc<RunService>, request: RunRequest) -> task::JoinHandle<Arc<RunReply>> {
    let service = Arc::clone(service);
    tokio::spawn(async move { service.run(request).await })
}

#[test]
fn a_repeated_request_id_replays_the_first_reply_and_never_runs_twice() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let service = rig.run_service(GRACE);
        let code = "return Math.random();";
        let first = service
            .run(request(code, meta(Some("call-1"), None)?)?)
            .await;
        assert_eq!(first.status, ReplyStatus::Ok);
        let repeat = service
            .run(request(code, meta(Some("call-1"), None)?)?)
            .await;
        assert_eq!(
            *repeat, *first,
            "the repeat is the first reply, id and value included"
        );

        // A restart follows SIGTERM, which flushes the writer.
        rig.sink.flush().await?;
        let restarted = rig.restarted_service(GRACE).await?;
        let after_restart = restarted
            .run(request(code, meta(Some("call-1"), None)?)?)
            .await;
        assert_eq!(
            *after_restart, *first,
            "after a restart the store replays it, byte for byte"
        );
        assert_eq!(runs_of(&rig, "call-1").await?.len(), 1, "it ran once");
        Ok(())
    })
}

#[test]
fn a_repeat_while_running_joins_the_run() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let service = rig.run_service(GRACE);
        let code =
            "await new Promise((resolve) => setTimeout(resolve, 300)); return Math.random();";
        let first = caller(&service, request(code, meta(Some("call-2"), None)?)?);
        time::sleep(Duration::from_millis(50)).await;
        let repeat = service
            .run(request(code, meta(Some("call-2"), None)?)?)
            .await;
        let first = first.await?;
        assert_eq!(
            *repeat, *first,
            "the repeat waited for the first run's reply"
        );
        assert_eq!(runs_of(&rig, "call-2").await?.len(), 1, "it ran once");
        Ok(())
    })
}

#[test]
fn after_the_replay_window_a_repeat_is_a_duplicate_naming_the_first_run() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::with_writer(WriterConfig {
            replay_window: Duration::ZERO,
            ..WriterConfig::default()
        })
        .await?;
        let first = rig
            .run_service(GRACE)
            .run(request("return 1;", meta(Some("call-3"), None)?)?)
            .await;
        rig.sink.flush().await?;
        let repeat = rig
            .restarted_service(GRACE)
            .await?
            .run(request(
                "return 1;",
                RunMeta {
                    access: Some(RunAccess::Read),
                    ..meta(Some("call-3"), None)?
                },
            )?)
            .await;
        assert_eq!(
            repeat.access,
            Some(RunAccess::Read),
            "an expired replay is this new call's refusal"
        );
        assert_ne!(
            repeat.id, first.id,
            "the refusal is this call's own, so it never reads as the first run's reply"
        );
        assert_eq!(repeat.effects, ReplyEffects::None, "this call sent nothing");
        let error = error_of(&repeat)?;
        assert_eq!(
            (error.owner, error.code.as_str(), error.delivery),
            (
                ErrorOwner::Host,
                "duplicate_request",
                Some(ReplyDelivery::NotSent)
            )
        );
        assert!(
            error.message.contains(&first.id.to_string()),
            "it names the run that already happened: {}",
            error.message
        );
        assert!(
            !error.retryable,
            "the first run happened; repeating it is not safe"
        );
        assert_eq!(
            runs_of(&rig, "call-3").await?.len(),
            1,
            "the refusal is on the record without the request id, which stays the first run's"
        );
        assert_eq!(
            rig.store
                .run_summary(repeat.id)
                .await?
                .and_then(|run| run.access),
            Some(RunAccess::Read)
        );
        Ok(())
    })
}

#[test]
fn replay_is_scoped_by_task_when_the_call_has_one() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        // The browser tab scope, as before task scope: a request without a task may repeat a run
        // of any task (`under_task_scope_a_request_without_a_task_repeats_only_a_run_without_one`).
        rig.settings
            .patch(br#"{"tabs":{"scope":"browser"}}"#)
            .await?;
        let service = rig.run_service(GRACE);
        let code = "return Math.random();";
        let first = service
            .run(request(code, meta(Some("call-4"), Some("task-a"))?)?)
            .await;
        let other_task = service
            .run(request(code, meta(Some("call-4"), Some("task-b"))?)?)
            .await;
        assert_ne!(
            other_task.id, first.id,
            "another task's request id is its own"
        );
        let any_task = service
            .run(request(code, meta(Some("call-4"), None)?)?)
            .await;
        assert_eq!(
            any_task.id, first.id,
            "without a task the earliest run with the id answers"
        );
        assert_eq!(runs_of(&rig, "call-4").await?.len(), 2);
        Ok(())
    })
}

#[test]
fn returning_cuts_pending_ops_and_the_reply_says_which() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        // The pause lets the hang's task start and send before the script returns.
        let code = "__neo.invoke('test.hang', {});\nawait new Promise((resolve) => setTimeout(resolve, 50));\nreturn 1;";
        let reply = rig
            .run_service(GRACE)
            .run(request(code, meta(None, None)?)?)
            .await;
        assert_eq!(reply.status, ReplyStatus::Ok);
        assert_eq!(reply.value, json!(1));
        let cut = reply.not_awaited.first().ok_or("the hang was cut short")?;
        assert_eq!(cut.name, "test.hang");
        assert!(
            cut.site
                .as_deref()
                .is_some_and(|site| site.starts_with("run:1:")),
            "named with the line that started it: {:?}",
            cut.site
        );
        assert_eq!(
            reply.effects,
            ReplyEffects::Unknown,
            "the cut write was sent, so the run may have changed the page"
        );
        assert_eq!(
            reply.unknown.first().map(|note| note.operation_id),
            Some(cut.operation_id)
        );
        Ok(())
    })
}

#[test]
fn a_pending_event_pull_ends_quietly_when_the_script_returns() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        // Started and never awaited, as the prelude's event pump is once a listener exists. The
        // pause lets its task start before the script returns.
        let code = "__neo.invoke('test.pull', {});\nawait new Promise((resolve) => setTimeout(resolve, 50));\nreturn 1;";
        let reply = rig
            .run_service(GRACE)
            .run(request(code, meta(None, None)?)?)
            .await;
        assert_eq!((reply.status, &reply.value), (ReplyStatus::Ok, &json!(1)));
        assert!(
            reply.not_awaited.is_empty(),
            "the run's end is how a pull ends, so the reply names no op the script left behind: {:?}",
            reply.not_awaited
        );
        assert_eq!(reply.effects, ReplyEffects::None, "a pull changes nothing");
        rig.sink.flush().await?;
        let pull = rig
            .store
            .operation(OperationId::new(reply.id, 1))
            .await?
            .ok_or("the pull is the run's first op, on the record")?;
        assert_eq!(pull.name, "test.pull");
        assert_eq!(
            (pull.outcome, pull.delivery, pull.error),
            (Some(Outcome::Cancelled), Some(Delivery::NotSent), None),
            "cancelled and never sent, with no error on the record: nothing failed"
        );
        Ok(())
    })
}

#[test]
fn a_caller_leaving_stops_a_run_without_a_request_id_at_once() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let service = rig.run_service(GRACE);
        let code = "await new Promise((resolve) => setTimeout(resolve, 600000));";
        let leaving = caller(&service, request(code, meta(None, Some("task-left"))?)?);
        until_status(&rig, "task-left", RunStatus::Running).await?;
        leaving.abort();
        let ended = until_status(&rig, "task-left", RunStatus::Cancelled).await?;
        assert_eq!(
            ended.error.map(|error| (error.owner, error.code)),
            Some((ErrorOwner::Host, "cancelled".to_owned())),
            "nobody can collect a run without a requestId, so it stops at once"
        );
        Ok(())
    })
}

#[test]
fn a_request_id_run_outlives_its_caller_and_a_retry_joins_it() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let service = rig.run_service(GRACE);
        let code = "await new Promise((resolve) => setTimeout(resolve, 500)); return 42;";
        let leaving = caller(
            &service,
            request(code, meta(Some("call-5"), Some("task-5"))?)?,
        );
        until_status(&rig, "task-5", RunStatus::Running).await?;
        leaving.abort();
        let retry = service
            .run(request(code, meta(Some("call-5"), Some("task-5"))?)?)
            .await;
        assert_eq!(
            retry.status,
            ReplyStatus::Ok,
            "the transport blip cost nothing"
        );
        assert_eq!(retry.value, json!(42));
        assert_eq!(
            runs_of(&rig, "call-5").await?.len(),
            1,
            "the retry joined; it did not run again"
        );
        Ok(())
    })
}

#[test]
fn an_orphaned_run_stops_after_the_grace_and_a_retry_replays_its_end() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let grace = Duration::from_millis(300);
        let service = rig.run_service(grace);
        let code = "await new Promise((resolve) => setTimeout(resolve, 600000));";
        let leaving = caller(
            &service,
            request(code, meta(Some("call-6"), Some("task-6"))?)?,
        );
        until_status(&rig, "task-6", RunStatus::Running).await?;
        leaving.abort();
        let ended = until_status(&rig, "task-6", RunStatus::Cancelled).await?;
        let retry = service
            .run(request(code, meta(Some("call-6"), Some("task-6"))?)?)
            .await;
        assert_eq!(
            retry.id, ended.id,
            "a retry after the stop gets the stopped run, not a new one"
        );
        assert_eq!(retry.status, ReplyStatus::Cancelled);
        Ok(())
    })
}

#[test]
fn an_unreadable_trace_refuses_a_request_id_rather_than_risk_a_second_run() -> Result<(), TestError>
{
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        execute_sql(&rig, "DROP TABLE runs").await?;
        let reply = rig
            .run_service(GRACE)
            .run(request(
                "return 1;",
                RunMeta {
                    access: Some(RunAccess::Read),
                    ..meta(Some("call-7"), None)?
                },
            )?)
            .await;
        assert_eq!(
            reply.access,
            Some(RunAccess::Read),
            "valid metadata survives ledger lookup failure"
        );
        let error = error_of(&reply)?;
        assert_eq!(
            (error.owner, error.code.as_str()),
            (ErrorOwner::Neo, "trace_unavailable")
        );
        assert!(
            error.retryable,
            "nothing ran, so the host may retry once the store is back"
        );
        Ok(())
    })
}

#[tokio::test]
async fn a_request_the_trace_lost_is_refused_after_the_window_never_run_again()
-> Result<(), TestError> {
    let rig = TestRig::with_writer(WriterConfig {
        batch_max: 1,
        ..WriterConfig::default()
    })
    .await?;
    lose_lost_starts(&rig).await?;
    let _clock = ManualClock::pause();
    let limits = LedgerLimits {
        replay_window: SHORT_WINDOW,
        ..LedgerLimits::default()
    };
    let ledger = RequestLedger::new(rig.store.clone(), rig.sink.clone(), limits);
    let first = run_once(&rig, &ledger, "lost-1").await?;
    // Whichever flush runs first is told of the loss; the store shows what landed.
    let _lost = rig.sink.flush().await;
    assert_eq!(
        rig.store.run(first.id).await?.map(|run| run.summary.id),
        None,
        "the writer lost the run's records"
    );
    match admit(&ledger, "lost-1").await? {
        Admission::Replay(reply) => assert_eq!(reply.id, first.id),
        _ => return Err("within the window a repeat replays the first reply".into()),
    }
    time::advance(SHORT_WINDOW * 2).await;
    match admit(&ledger, "lost-1").await? {
        Admission::Duplicate(run) => assert_eq!(run, first.id, "the refusal names the run"),
        _ => {
            return Err(
                "memory is the only proof the request ran, so a late repeat is refused".into(),
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn once_too_many_requests_are_unrecorded_a_new_request_id_is_refused() -> Result<(), TestError>
{
    let rig = TestRig::with_writer(WriterConfig {
        batch_max: 1,
        ..WriterConfig::default()
    })
    .await?;
    lose_lost_starts(&rig).await?;
    let _clock = ManualClock::pause();
    let limits = LedgerLimits {
        replay_window: SHORT_WINDOW,
        max_unrecorded: 1,
    };
    let ledger = RequestLedger::new(rig.store.clone(), rig.sink.clone(), limits);
    let first = run_once(&rig, &ledger, "kept-1").await?;
    rig.sink.flush().await?;
    time::advance(SHORT_WINDOW * 2).await;
    stored_replay(&ledger, "kept-1", first.id).await?;
    let second = run_once(&rig, &ledger, "kept-2").await.map_err(|error| {
        format!("a request the trace stored leaves memory and holds no place: {error}")
    })?;
    rig.sink.flush().await?;
    run_once(&rig, &ledger, "lost-2").await?;
    time::advance(SHORT_WINDOW * 2).await;
    stored_replay(&ledger, "kept-2", second.id).await?;
    match admit(&ledger, "fresh-1").await? {
        Admission::Unavailable(error) => {
            assert_eq!(error.code(), ErrorCode::TRACE_UNAVAILABLE);
        }
        _ => {
            return Err("memory is full of unrecorded requests, so a new one is refused".into());
        }
    }
    assert!(
        matches!(admit(&ledger, "lost-2").await?, Admission::Duplicate(_)),
        "the unrecorded request is still refused"
    );
    Ok(())
}

#[test]
fn a_repeat_that_races_the_first_runs_commit_joins_it() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let ledger =
            RequestLedger::new(rig.store.clone(), rig.sink.clone(), LedgerLimits::default());
        // The repeat misses memory and is held before its store lookup; meanwhile the first
        // call is admitted and its running row commits.
        let (held, resume) = ledger.pause_next_store_lookup();
        let racing = Arc::clone(&ledger);
        let repeat = tokio::spawn(async move { admit(&racing, "race-1").await });
        held.await?;
        let handle = RunHandle::new(RunId::new(), Duration::ZERO, None);
        let Admission::Fresh(ticket) = ledger
            .admit(&meta(Some("race-1"), None)?, &handle, TabsScope::Task)
            .await
        else {
            return Err("the first call to reach the ledger's claim runs".into());
        };
        rig.sink.run_started(RunStarted {
            id: handle.id(),
            code: "return 1;".to_owned(),
            request_id: Some(RequestId::parse("race-1")?),
            task_id: None,
            host_data: None,
            tabs_scope: RunTabsScope::Browser,
            access: None,
            at: EpochMillis::now(),
        });
        rig.sink.flush().await?;
        resume.send(()).map_err(|()| "the repeat is held")?;
        let Admission::Join(waiter) = repeat.await?? else {
            return Err("while the first run is running, the repeat waits for it".into());
        };
        ticket.finish(Arc::new(RunReply::crashed(handle.id())));
        assert_eq!(
            waiter.reply().await.id,
            handle.id(),
            "the repeat gets the first run's reply"
        );
        Ok(())
    })
}

#[test]
fn a_panicking_run_task_still_answers_records_its_end_and_the_next_run_works()
-> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let service = rig.run_service(GRACE);
        service.crash_next_run();
        let crashed = service
            .run(request("return 1;", meta(Some("call-8"), None)?)?)
            .await;
        let error = error_of(&crashed)?;
        assert_eq!(
            (error.owner, error.code.as_str()),
            (ErrorOwner::Neo, "internal_error")
        );
        assert_eq!(
            crashed.effects,
            ReplyEffects::Unknown,
            "its ops may have sent anything"
        );
        let recorded = runs_of(&rig, "call-8").await?;
        assert_eq!(
            recorded.first().map(|run| (run.id, run.status)),
            Some((crashed.id, RunStatus::Error)),
            "the guard recorded the run's end while the task unwound"
        );
        let repeat = service
            .run(request("return 1;", meta(Some("call-8"), None)?)?)
            .await;
        assert_eq!(
            *repeat, *crashed,
            "a crashed request answers with its crash, never a new run"
        );
        let next = service
            .run(request("return 2;", meta(Some("call-9"), None)?)?)
            .await;
        assert_eq!((next.status, &next.value), (ReplyStatus::Ok, &json!(2)));
        Ok(())
    })
}

#[test]
fn a_new_task_gets_a_fresh_tab_and_a_known_task_keeps_its_tab_across_a_restart()
-> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let owner = rig.owner_tab("https://owner.example/").await?;
        let touch = "await __neo.invoke('test.touch', { page });\nreturn (await __neo.invoke('test.touch', { page })).tab;";
        let first = rig
            .run_service(GRACE)
            .run(request(touch, meta(None, Some("task-t"))?)?)
            .await;
        let tab = first.value.as_i64().ok_or("a tab id")?;
        assert_ne!(
            tab, owner.tab.0,
            "a new task never inherits a tab it did not use"
        );
        rig.sink.flush().await?;

        let restarted = rig.restarted_service(GRACE).await?;
        let page_tab = "return page.toJSON().tab;";
        let again = restarted
            .run(request(page_tab, meta(None, Some("task-t"))?)?)
            .await;
        assert_eq!(
            again.value,
            json!(tab),
            "the tab-holders file keeps the task's tab across a restart of Neo's server"
        );
        let other = restarted
            .run(request(
                "return page.toJSON().id;",
                meta(None, Some("task-u"))?,
            )?)
            .await;
        assert_eq!(
            other.value,
            Value::Null,
            "another new task starts with no tab yet"
        );
        Ok(())
    })
}

#[test]
fn context_pages_lists_a_tab_opened_before_the_run_in_its_first_statement() -> Result<(), TestError>
{
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let owner = rig.owner_tab("https://owner.example/?code=7Qx").await?;
        let code =
            "return context.pages().map((tab) => ({ brand: tab.toJSON(), url: tab.url() }));";
        let reply = rig
            .run_service(GRACE)
            .run(request(code, meta(None, None)?)?)
            .await;
        assert_eq!(reply.status, ReplyStatus::Ok, "{reply:?}");
        assert_eq!(
            reply.value,
            json!([{
                "brand": { "$neo": "page", "tab": owner.tab.0 },
                "url": "https://owner.example/?code=7Qx",
            }]),
            "every open tab before any op, its URL as the browser reports it"
        );
        Ok(())
    })
}

#[test]
fn without_the_browser_a_call_is_refused_and_its_request_id_stays_free() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let service = rig.run_service(GRACE);
        rig.fake.drop_connection();
        let refused = service
            .run(request("return 1;", meta(Some("call-10"), None)?)?)
            .await;
        let error = error_of(&refused)?;
        assert_eq!(
            (error.owner, error.code.as_str()),
            (ErrorOwner::Neo, "browser_unavailable")
        );
        rig.fake.reconnect();
        let retry = service
            .run(request("return 1;", meta(Some("call-10"), None)?)?)
            .await;
        assert_eq!(
            retry.status,
            ReplyStatus::Ok,
            "nothing ran, so the retry runs"
        );
        assert_ne!(retry.id, refused.id);
        Ok(())
    })
}

/// A script chooses the texts in two of the door's own errors: what it threw, and an unknown
/// method's name. The door clips each one (`dispatch::clip`), so a script cannot grow the run's
/// error, or the trace's op name, without bound.
#[test]
fn a_scripts_error_texts_are_clipped_at_the_doors_limits() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let service = rig.run_service(GRACE);
        let thrown = service
            .run(request(
                "throw new Error('x'.repeat(5000));",
                meta(None, None)?,
            )?)
            .await;
        let message = &error_of(&thrown)?.message;
        let kept = format!("{}…", "x".repeat(TEXT_CHARS));
        assert!(
            message.contains(&kept) && !message.contains(&format!("{}x", "x".repeat(TEXT_CHARS))),
            "a thrown message keeps TEXT_CHARS characters, the cut marked: {}",
            message
                .get(message.len().saturating_sub(32)..)
                .unwrap_or_default()
        );

        let unknown = service
            .run(request(
                "await __neo.invoke('y'.repeat(200), {});",
                meta(None, None)?,
            )?)
            .await;
        let error = error_of(&unknown)?;
        assert_eq!(error.code, "method_unavailable");
        assert!(
            error.message.contains(&format!("`{}…`", "y".repeat(128))),
            "an unknown name keeps 128 characters in its refusal: {}",
            error.message
        );
        Ok(())
    })
}

#[test]
fn the_deadline_times_the_run_out() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let mut short = request("await new Promise(() => {});", meta(None, None)?)?;
        short.timeout = RunTimeout::from_millis(Some(300))?;
        let started = time::Instant::now();
        let reply = rig.run_service(GRACE).run(short).await;
        assert_eq!(reply.status, ReplyStatus::Timeout);
        assert_eq!(error_of(&reply)?.code, "run_timeout");
        assert!(
            started.elapsed() < Duration::from_millis(300) + Defaults::TEARDOWN_GRACE * 2,
            "the deadline stops it, then the grace ends the script that awaits forever"
        );
        Ok(())
    })
}

/// A run's reply waits on no tab's init-script removal. Its script registered one on a tab whose
/// renderer then never answers the removal (a busy tab): the run still answers well inside the
/// teardown grace that a wait for the removal would take, and the removal was sent. A first run
/// on the tab, whose removal is answered, starts the Playwright facade and attaches the tab, so
/// the run measured holds only its op and its teardown.
#[test]
fn a_runs_reply_does_not_wait_for_its_init_scripts_to_leave_a_busy_tab() -> Result<(), TestError> {
    const ADD: &str = "Page.addScriptToEvaluateOnNewDocument";
    const REMOVE: &str = "Page.removeScriptToEvaluateOnNewDocument";
    on_neo_runtime(async {
        let mut rig = TestRig::new().await?;
        let page = rig.owner_tab("https://example.test/").await?;
        rig.dispatcher = rig.builtin_dispatcher()?;
        rig.fake.answer(ADD, json!({ "identifier": "script-1" }));
        let service = rig.run_service(GRACE);
        let input =
            json!({ "page": { "$neo": "page", "tab": page.tab }, "source": "window.seen = 1" });
        let code = format!("await __neo.invoke('page.addInitScript', {input}); return 1;");
        let removals = |count: usize| {
            rig.fake.received_matching(move |calls| {
                (calls.iter().filter(|call| call.method == REMOVE).count() >= count).then_some(())
            })
        };

        let first = service.run(request(&code, meta(None, None)?)?).await;
        assert_eq!(first.status, ReplyStatus::Ok, "{first:?}");
        within(Defaults::TEARDOWN_GRACE, removals(1))
            .await?
            .map_err(|error| format!("the first run's removal is sent and answered: {error}"))?;

        rig.fake.hang(REMOVE);
        let started = time::Instant::now();
        let reply = service.run(request(&code, meta(None, None)?)?).await;
        let elapsed = started.elapsed();
        assert_eq!(reply.status, ReplyStatus::Ok, "{reply:?}");
        assert!(
            elapsed < Defaults::TEARDOWN_GRACE,
            "the reply left before a wait for the hung removal could end: {elapsed:?}"
        );
        within(Defaults::TEARDOWN_GRACE, removals(2))
            .await?
            .map_err(|error| format!("the second run's removal is sent: {error}"))?;
        Ok(())
    })
}

#[test]
fn a_refused_call_is_recorded_without_its_request_id() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let service = rig.run_service(GRACE);
        let error = OperationError::host(ErrorCode::INVALID_META, "taskId must be 1 to 128 bytes");
        let refused = service.refuse(
            "return 1;".to_owned(),
            meta(Some("call-11"), Some("task-r"))?,
            &error,
        );
        let run = until_status(&rig, "task-r", RunStatus::Error).await?;
        assert_eq!(run.id, refused.id, "the reply's id resolves in the trace");
        assert_eq!(
            run.request_id, None,
            "a recorded request id would refuse the retry for good"
        );
        let retry = service
            .run(request("return 1;", meta(Some("call-11"), None)?)?)
            .await;
        assert_eq!(retry.status, ReplyStatus::Ok, "the corrected retry runs");
        Ok(())
    })
}

/// A reply too large to carry its bytes names them, and they are on disk beside
/// the trace by the time the caller has the reply.
#[test]
fn a_reply_over_the_limit_names_blobs_already_kept_with_the_run() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let code = "return { shot: new Uint8Array(300 * 1024).fill(9) };";
        let reply = rig
            .run_service(GRACE)
            .run(request(code, meta(None, None)?)?)
            .await;
        assert_eq!(reply.status, ReplyStatus::Ok, "{reply:?}");
        assert_eq!(
            reply.value,
            json!({ "shot": { "$neo": "blob", "id": "b0", "size": 300 * 1024 } })
        );
        let kept = rig
            .store
            .outputs()
            .open_blob(reply.id, BlobId::new(0))
            .await?
            .ok_or("the blob is kept before the reply")?;
        assert_eq!(kept.size, 300 * 1024);
        Ok(())
    })
}

/// A client publication can fail after native input completed. Local error fields are not
/// trusted op failures, but recorded writes still make the entire run unsafe to repeat.
#[test]
fn a_local_observation_failure_after_a_completed_write_is_not_retryable() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let code = r"
            await context.newPage();
            throw Object.assign(new Error('Navigation events were lost before click completion'), {
                delivery: 'unknown', retryable: true, owner: 'neo', operationId: 'forged'
            });
        ";
        let reply = rig
            .run_service(GRACE)
            .run(request(code, meta(None, None)?)?)
            .await;
        assert_eq!(reply.effects, ReplyEffects::Done);
        let error = error_of(&reply)?;
        assert_eq!(error.code, "script_error");
        assert!(
            !error.retryable,
            "a local error never makes a completed write safe to replay"
        );
        assert_eq!(
            error.operation_id, None,
            "the realm cannot forge trusted operation provenance"
        );
        assert_eq!(error.delivery, None);
        Ok(())
    })
}

#[test]
fn unhosted_runs_have_fresh_unowned_defaults_and_replay_without_tasks() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let service = rig.run_service(GRACE);
        let code = r"
            await __neo.invoke('test.touch', { page });
            const opened = await context.newPage();
            return { tab: page.tabId, owner: page.taskId, opened: opened.tabId, openedOwner: opened.taskId };
        ";
        let previous = service.run(request(code, meta(None, None)?)?).await;
        let (first, second) = tokio::join!(
            service.run(request(code, meta(Some("plain-one"), None)?)?),
            service.run(request(code, meta(Some("plain-two"), None)?)?),
        );
        let mut tabs = HashSet::new();
        for reply in [&previous, &first, &second] {
            assert_eq!(reply.status, ReplyStatus::Ok, "{reply:?}");
            assert_eq!(reply.value["owner"], Value::Null);
            assert_eq!(reply.value["openedOwner"], Value::Null);
            assert!(
                reply.tasks.is_empty(),
                "plain Playwright never starts a task"
            );
            for key in ["tab", "opened"] {
                assert!(
                    tabs.insert(reply.value[key].as_i64().ok_or("tab id")?),
                    "every open is fresh"
                );
            }
        }
        assert_eq!(rig.fake.tabs().len(), 6, "earlier runs' tabs remain open");
        rig.sink.flush().await?;
        let replay = rig
            .restarted_service(GRACE)
            .await?
            .run(request(code, meta(Some("plain-one"), None)?)?)
            .await;
        assert_eq!(*replay, *first, "replay never opens another tab");
        assert_eq!(rig.fake.tabs().len(), 6);
        Ok(())
    })
}

#[test]
fn parallel_scripts_attach_their_default_and_new_pages_to_their_own_tasks() -> Result<(), TestError>
{
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let service = rig.run_service(GRACE);
        let code = r"
            const task = await neo.createTask('parallel');
            await __neo.invoke('test.touch', { page });
            const opened = await context.newPage();
            return { id: task.id, tab: page.tabId, owner: page.taskId,
                opened: opened.tabId, openedOwner: opened.taskId,
                pages: task.pages().map(p => p.tabId) };
        ";
        let (first, second) = tokio::join!(
            service.run(request(code, meta(None, None)?)?),
            service.run(request(code, meta(None, None)?)?),
        );
        let mut tabs = HashSet::new();
        for reply in [&first, &second] {
            assert_eq!(reply.status, ReplyStatus::Ok, "{reply:?}");
            assert_eq!(reply.value["owner"], reply.value["id"]);
            assert_eq!(reply.value["openedOwner"], reply.value["id"]);
            assert_eq!(
                reply.value["pages"],
                json!([reply.value["tab"], reply.value["opened"]])
            );
            assert_eq!(reply.tasks.len(), 1);
            assert_eq!(reply.tasks[0].tabs.len(), 2);
            for key in ["tab", "opened"] {
                assert!(
                    tabs.insert(reply.value[key].as_i64().ok_or("tab id")?),
                    "tasks never share tabs"
                );
            }
        }
        assert_ne!(first.value["id"], second.value["id"]);
        Ok(())
    })
}

#[test]
fn closing_a_script_pick_restores_the_host_task_and_known_defaults_stay_fixed()
-> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let service = rig.run_service(GRACE);
        let first = service
            .run(request(
                r"
            const task = await neo.createTask('temporary');
            await task.close();
            await __neo.invoke('test.touch', { page });
            const opened = await context.newPage();
            return { tab: page.tabId, owner: page.taskId, openedOwner: opened.taskId };
        ",
                meta(None, Some("host-task"))?,
            )?)
            .await;
        assert_eq!(first.status, ReplyStatus::Ok, "{first:?}");
        assert_eq!(first.value["owner"], "host-task");
        assert_eq!(first.value["openedOwner"], "host-task");
        assert_eq!(first.tasks[0].kind, TaskKind::Closed);
        let TaskPage::Tab(host_tab) = rig.tabs.task_page(&TaskId::parse("host-task")?) else {
            return Err("host tab".into());
        };
        let second = service
            .run(request(
                r"
            const task = await neo.createTask('another');
            await __neo.invoke('test.touch', { page });
            const opened = await context.newPage();
            return { tab: page.tabId, owner: page.taskId, id: task.id, openedOwner: opened.taskId };
        ",
                meta(None, Some("host-task"))?,
            )?)
            .await;
        assert_eq!(second.status, ReplyStatus::Ok, "{second:?}");
        assert_eq!(second.value["tab"], json!(host_tab.tab));
        assert_eq!(second.value["owner"], "host-task");
        assert_eq!(second.value["openedOwner"], second.value["id"]);
        Ok(())
    })
}

#[test]
fn failed_scripts_keep_created_and_fetched_tasks_in_first_touch_order() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let code = "const first = await __neo.invoke('neo.createTask', { name: ' first ' });\nconst second = await __neo.invoke('neo.createTask', { name: 'second' });\nawait __neo.invoke('neo.task', { id: first.id });\nthrow new Error('later failure');";
        let reply = rig
            .run_service(GRACE)
            .run(request(code, meta(None, None)?)?)
            .await;
        assert_eq!(reply.status, ReplyStatus::Error);
        assert_eq!(reply.tasks.len(), 2);
        assert_eq!(reply.tasks[0].name.as_deref(), Some("first"));
        assert_eq!(reply.tasks[1].name.as_deref(), Some("second"));
        assert_eq!(reply.tasks[0].kind, TaskKind::Created);
        assert!(reply.tasks.iter().all(|task| task.tabs.is_empty()));
        let fetched = rig.run_service(GRACE).run(request(
            &format!("await __neo.invoke('neo.task', {{ id: '{}' }}); throw new Error('failed again');", reply.tasks[0].id),
            meta(None, None)?,
        )?).await;
        assert_eq!(fetched.tasks[0].kind, TaskKind::Fetched);
        assert_eq!(fetched.tasks[0].id, reply.tasks[0].id);
        Ok(())
    })
}

#[test]
fn host_defaults_keep_their_own_tab_and_only_report_explicit_fetches() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        // The browser tab scope: a run without a task fetches a host's task, and a host task's
        // run reaches the user's tab (`under_task_scope_a_host_task_keeps_to_its_own_tabs`).
        rig.settings
            .patch(br#"{"tabs":{"scope":"browser"}}"#)
            .await?;
        let service = rig.run_service(GRACE);
        let first = service
            .run(request(
                "return (await __neo.invoke('test.touch', { page })).tab;",
                meta(None, Some("host-task"))?,
            )?)
            .await;
        assert_eq!(first.status, ReplyStatus::Ok, "{first:?}");
        assert!(
            first.tasks.is_empty(),
            "host-only task ids stay out of recovery notes"
        );
        let tab = TabId(first.value.as_i64().ok_or("tab id")?);
        assert_eq!(rig.tabs.owner(tab), Some(TaskId::parse("host-task")?));
        let again = service
            .run(request(
                "return page.toJSON().tab;",
                meta(None, Some("host-task"))?,
            )?)
            .await;
        assert_eq!(again.value, first.value);
        let fetched = service
            .run(request(
                "return await __neo.invoke('neo.task', { id: 'host-task' });",
                meta(None, None)?,
            )?)
            .await;
        assert_eq!(fetched.tasks[0].kind, TaskKind::Fetched);
        assert_eq!(
            fetched.value["pages"],
            json!([{ "$neo": "page", "tab": tab }])
        );
        let other = rig.owner_tab("https://other.example/").await?;
        let touched = service.run(request(
            &format!("return await __neo.invoke('test.touch', {{ page: {{ '$neo': 'page', tab: {} }} }});", other.tab.0),
            meta(None, Some("host-task"))?,
        )?).await;
        assert_eq!(touched.status, ReplyStatus::Ok);
        let last = service
            .run(request(
                "return page.toJSON().tab;",
                meta(None, Some("host-task"))?,
            )?)
            .await;
        assert_eq!(
            last.value, first.value,
            "a script's act on a user's tab never makes it the task's page: that is its own tab"
        );
        assert_eq!(
            rig.tabs.owner(other.tab),
            None,
            "touching never takes a user's tab"
        );
        Ok(())
    })
}

#[test]
fn task_notes_read_urls_at_reply_time() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let service = rig.run_service(GRACE);
        let code = "await neo.createTask(); await context.newPage(); await __neo.invoke('test.gate', {}); await __neo.invoke('test.gate', {});";
        let request = request(code, meta(None, None)?)?;
        let pending = tokio::spawn(async move { service.run(request).await });
        within(Duration::from_secs(5), rig.gate.wait()).await?;
        let tab = *rig.fake.tabs().first().ok_or("opened tab")?;
        assert!(
            rig.fake
                .navigate_tab(tab, "https://changed.example/", "Changed")
        );
        within(Duration::from_secs(5), rig.gate.wait()).await?;
        let reply = within(Duration::from_secs(5), pending).await??;
        assert_eq!(reply.tasks[0].tabs[0].url, "https://changed.example/");
        Ok(())
    })
}

#[test]
fn task_pages_keep_opening_order_across_context_and_task_openers() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let reply = rig
            .run_service(GRACE)
            .run(request(
                r"
            const task = await neo.createTask();
            const first = await context.newPage();
            const second = await task.newPage();
            const third = await context.newPage();
            const fourth = await task.newPage();
            return {
                expected: [first.tabId, second.tabId, third.tabId, fourth.tabId],
                actual: task.pages().map(p => p.tabId),
                owners: task.pages().map(p => p.taskId),
                id: task.id
            };
        ",
                meta(None, None)?,
            )?)
            .await;
        assert_eq!(reply.status, ReplyStatus::Ok, "{reply:?}");
        assert_eq!(reply.value["actual"], reply.value["expected"]);
        assert_eq!(reply.value["owners"], json!(vec![&reply.value["id"]; 4]));
        Ok(())
    })
}

#[test]
fn metadata_only_replays_in_memory_and_refuses_a_repeat_after_restart() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::with_writer(WriterConfig {
            metadata_only: true,
            ..WriterConfig::default()
        })
        .await?;
        rig.settings.patch(br#"{"trace":{"values":"on"}}"#).await?;
        let service = rig.run_service(GRACE);
        let id = "private-retry";
        let call = |code| request(code, meta(Some(id), None)?);
        let code = r"
            const note = 'private-' + Math.random()
            console.log(note)
            const echo = await __neo.invoke('test.echo', {note})
            return {echo, bytes: Buffer.from(note.repeat(40000))}
        ";
        let first = service.run(call(code)?).await;
        assert_eq!(first.status, ReplyStatus::Ok);
        let secret = first.value["echo"]["note"].as_str().ok_or("missing echo")?;
        assert!(secret.starts_with("private-"));
        assert!(first.logs.iter().any(|line| line.text.contains(secret)));
        assert!(
            first
                .blobs
                .get("b0")
                .is_some_and(|bytes| bytes.starts_with(secret.as_bytes()))
        );
        rig.sink.flush().await?;
        let row = rig
            .store
            .run(first.id)
            .await?
            .ok_or("missing request row")?;
        assert_eq!(row.summary.values.as_deref(), Some("off"));
        assert!(row.code.is_none() && row.result.is_none());
        assert!(
            rig.store
                .replay(first.id, EpochMillis::now())
                .await?
                .is_none()
        );
        assert!(
            !rig.dir
                .path()
                .join("outputs")
                .join(first.id.to_string())
                .exists()
        );
        for file in ["trace.db", "trace.db-wal"] {
            let bytes = fs::read(rig.dir.path().join(file)).await?;
            assert!(
                !bytes
                    .windows(secret.len())
                    .any(|part| part == secret.as_bytes())
            );
        }
        let retry = service.run(call("throw new Error('ran twice')")?).await;
        assert!(
            retry == first,
            "the live retry must include the original bytes and logs"
        );
        let restarted = rig.restarted_service(GRACE).await?;
        let duplicate = restarted.run(call("return 'ran twice'")?).await;
        let error = error_of(&duplicate)?;
        assert_eq!(error.code, "duplicate_request");
        assert!(!error.retryable);
        assert_eq!(runs_of(&rig, id).await?.len(), 1);
        Ok(())
    })
}

/// Value omission changes persistence only: a caller still receives and can fetch its result.
#[test]
fn values_off_preserves_the_reply_blobs_and_memory_replay_but_not_restart_replay()
-> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        rig.settings.patch(br#"{"trace":{"values":"off"}}"#).await?;
        let service = rig.run_service(GRACE);
        let code = "return { shot: new Uint8Array(300 * 1024).fill(9) };";
        let first = service
            .run(request(code, meta(Some("off-reply"), None)?)?)
            .await;
        assert_eq!(first.status, ReplyStatus::Ok);
        let blob = rig
            .store
            .outputs()
            .open_blob(first.id, BlobId::new(0))
            .await?
            .ok_or("reply blob")?;
        assert_eq!(blob.size, 300 * 1024);
        let sidecar = rig
            .dir
            .path()
            .join(format!("outputs/{}/blob-expiry", first.id));
        let until: i64 = fs::read_to_string(&sidecar).await?.parse()?;
        let now = EpochMillis::now().millis();
        assert!(
            until > now && until <= now + 600_000,
            "expiry is the absolute ten-minute reply window"
        );
        rig.sink.flush().await?;
        let row = rig.store.run(first.id).await?.ok_or("run")?;
        assert_eq!(row.summary.values.as_deref(), Some("off"));
        assert!(row.code.is_none() && row.result.is_none());
        assert!(
            rig.store
                .replay(first.id, EpochMillis::now())
                .await?
                .is_none()
        );
        let repeat = service
            .run(request(
                "throw new Error('ran twice')",
                meta(Some("off-reply"), None)?,
            )?)
            .await;
        assert_eq!(
            *repeat, *first,
            "same-process memory replays the complete reply"
        );
        let after_restart = rig
            .restarted_service(GRACE)
            .await?
            .run(request(code, meta(Some("off-reply"), None)?)?)
            .await;
        assert_eq!(error_of(&after_restart)?.code, "duplicate_request");
        assert_eq!(
            runs_of(&rig, "off-reply")
                .await?
                .iter()
                .filter(|run| run.status == RunStatus::Ok)
                .count(),
            1
        );
        assert!(
            rig.store
                .outputs()
                .open_blob(first.id, BlobId::new(0))
                .await?
                .is_some()
        );
        Ok(())
    })
}

/// An off record remains the request-id authority after its in-memory reply expires.
#[tokio::test]
async fn values_off_does_not_execute_a_request_again_after_the_memory_window()
-> Result<(), TestError> {
    let rig = TestRig::with_writer(WriterConfig {
        batch_max: 1,
        ..WriterConfig::default()
    })
    .await?;
    rig.settings.patch(br#"{"trace":{"values":"off"}}"#).await?;
    let _clock = ManualClock::pause();
    let ledger = RequestLedger::new(
        rig.store.clone(),
        rig.sink.clone(),
        LedgerLimits {
            replay_window: SHORT_WINDOW,
            ..LedgerLimits::default()
        },
    );
    let first = run_once(&rig, &ledger, "off-expired").await?;
    rig.sink.flush().await?;
    assert!(
        rig.store
            .replay(first.id, EpochMillis::now())
            .await?
            .is_none()
    );
    time::advance(SHORT_WINDOW + Duration::from_millis(20)).await;
    assert!(
        matches!(admit(&ledger, "off-expired").await?, Admission::Duplicate(run) if run == first.id)
    );
    assert_eq!(runs_of(&rig, "off-expired").await?.len(), 1);
    Ok(())
}

/// The default debug-note path must not grow a stored payload in either recording mode.
#[test]
fn operation_notes_remain_unstored_through_the_real_dispatcher() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let service = rig.run_service(GRACE);
        for mode in ["on", "off"] {
            rig.settings
                .patch(json!({"trace":{"values":mode}}).to_string().as_bytes())
                .await?;
            let reply = service
                .run(request(
                    "return await __neo.invoke('test.echo', { note: 'dispatch-note-canary' });",
                    RunMeta::default(),
                )?)
                .await;
            assert_eq!(reply.status, ReplyStatus::Ok);
            rig.sink.flush().await?;
            let op = rig
                .store
                .operation(OperationId::new(reply.id, 1))
                .await?
                .ok_or("echo operation")?;
            assert!(
                op.notes.is_empty(),
                "call-log lines stay on the debug channel in both modes"
            );
        }
        Ok(())
    })
}

/// A separate process installs the real subscriber once; both its stderr and daily file must
/// suppress off-mode selectors and typed values while keeping the on-mode control visible.
#[test]
fn values_off_suppresses_real_call_log_values_at_debug() -> Result<(), TestError> {
    use std::process::Command;
    use std::{env, fs};

    let state = tempfile::tempdir()?;
    fs::write(state.path().join("launch.json"), "{}")?;
    let output = Command::new(env::current_exe()?)
        .args(["--ignored", "--exact", "run::tests::trace_values_log_probe", "--nocapture"])
        .env_clear().env("BROWSERCLAW_DIR", state.path()).env("HOME", state.path())
        .env("CLAW_LOG", "neo_server=debug,neo_playwright=debug,neo_trace=debug,neo_http=debug,neo_takeover=debug")
        .output()?;
    assert!(
        output.status.success(),
        "logging child failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8(output.stderr)?;
    let mut logged = String::new();
    for entry in fs::read_dir(state.path().join("logs"))? {
        let path = entry?.path();
        if path
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with("claw-sdk.log"))
        {
            logged.push_str(&fs::read_to_string(path)?);
        }
    }
    for text in [stderr, logged] {
        assert!(
            text.contains("selector-on-canary") && text.contains("filled-on-canary"),
            "on must keep its existing debug notes: {text}"
        );
        assert!(
            !text.contains("selector-off-canary") && !text.contains("filled-off-canary"),
            "off must suppress call-log values at the source: {text}"
        );
    }
    Ok(())
}

#[test]
#[ignore = "installs process-global logging in the subprocess above"]
fn trace_values_log_probe() -> Result<(), TestError> {
    use crate::{AppConfig, Logging};
    use std::env;
    use std::path::Path;

    let state = env::var_os("BROWSERCLAW_DIR").ok_or("child state")?;
    let logging = Logging::install(&AppConfig::load(&Path::new(&state).join("launch.json"))?)?;
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let service = rig.run_service(GRACE);
        for mode in ["on", "off"] {
            rig.settings
                .patch(json!({"trace":{"values":mode}}).to_string().as_bytes())
                .await?;
            let code = format!(
                "return await __neo.invoke('test.echo', {{note: \"selector-{mode}-canary filled-{mode}-canary\"}});"
            );
            let reply = service.run(request(&code, RunMeta::default())?).await;
            assert_eq!(reply.status, ReplyStatus::Ok);
        }
        rig.sink.flush().await?;
        Ok(())
    })?;
    drop(logging);
    Ok(())
}

// A run's built-in `page` is its task's own tab, the one its own script last acted on. These
// replay what broke it for the first host: `page.waitForTimeout` ends with the prelude reading
// the frames of every tab the run lists (FR-1), and the door counted those reads as the task
// acting on each tab, so the task's next run started on whichever tab answered last: another
// task's, or the browser's New Tab.

/// A task's first act opens its tab; the run returns that tab.
const OPEN_OWN_TAB: &str = "return (await __neo.invoke('test.touch', { page })).tab;";

/// What the prelude sends as `waitForTimeout` ends: a read of every listed tab, each with the
/// explicit empty call site that marks the prelude's own work (bootstrap.js `invoke`). The run's
/// own tab is read first, so a door that counted these reads would end on another tab.
const NEO_READS_EVERY_TAB: &str = r"
    await __neo.invoke('test.touch', { page }, { site: '' });
    for (const other of context.pages()) {
      if (other !== page) await __neo.invoke('test.touch', { page: other }, { site: '' });
    }
    return 1;";

/// The same reads in a loop that only the run's deadline ends, as a wait loop does when its
/// time runs out (the first host's card entry).
const NEO_READS_UNTIL_THE_DEADLINE: &str = r"
    for (;;) {
      await __neo.invoke('test.touch', { page }, { site: '' });
      for (const other of context.pages()) {
        if (other !== page) await __neo.invoke('test.touch', { page: other }, { site: '' });
      }
    }";

/// The script itself acts on every other tab it can reach through `context.pages()`.
const SCRIPT_ACTS_ON_OTHER_TABS: &str = r"
    for (const other of context.pages()) {
      if (other !== page) await __neo.invoke('test.touch', { page: other });
    }
    return 1;";

async fn run_in(
    service: &Arc<RunService>,
    task: &str,
    code: &str,
) -> Result<Arc<RunReply>, TestError> {
    Ok(service.run(request(code, meta(None, Some(task))?)?).await)
}

/// The tab the task's next run starts on, or null when it has none yet.
async fn next_page(service: &Arc<RunService>, task: &str) -> Result<Value, TestError> {
    let reply = run_in(service, task, "return page.tabId;").await?;
    assert_eq!(reply.status, ReplyStatus::Ok, "{reply:?}");
    Ok(reply.value.clone())
}

#[test]
fn neos_own_reads_of_other_tabs_leave_a_task_on_its_own_tab() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let service = rig.run_service(GRACE);
        let new_tab = rig.owner_tab("chrome://newtab/").await?;
        let mine = run_in(&service, "task-mine", OPEN_OWN_TAB)
            .await?
            .value
            .clone();
        let theirs = run_in(&service, "task-theirs", OPEN_OWN_TAB)
            .await?
            .value
            .clone();
        assert_ne!(mine, theirs, "each task opened its own tab");

        let waited = run_in(&service, "task-mine", NEO_READS_EVERY_TAB).await?;
        assert_eq!(waited.status, ReplyStatus::Ok, "{waited:?}");
        assert_eq!(
            next_page(&service, "task-mine").await?,
            mine,
            "a run that only waited leaves its task on its own tab, not {theirs} or the New Tab {}",
            new_tab.tab.0
        );

        let looped = service
            .run(RunRequest {
                #[cfg(feature = "hosted-run")]
                host: None,
                code: NEO_READS_UNTIL_THE_DEADLINE.to_owned(),
                timeout: RunTimeout::from_millis(Some(300))?,
                meta: meta(None, Some("task-mine"))?,
            })
            .await;
        assert_eq!(looped.status, ReplyStatus::Timeout, "{looped:?}");
        assert_eq!(
            next_page(&service, "task-mine").await?,
            mine,
            "nor one whose wait loop ran out of time"
        );
        assert_eq!(
            next_page(&service, "task-theirs").await?,
            theirs,
            "and the other task keeps its own tab"
        );
        Ok(())
    })
}

#[test]
fn a_script_acting_on_other_tabs_does_not_move_its_own_page() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let service = rig.run_service(GRACE);
        rig.owner_tab("chrome://newtab/").await?;
        let mine = run_in(&service, "task-mine", OPEN_OWN_TAB)
            .await?
            .value
            .clone();
        let theirs = run_in(&service, "task-theirs", OPEN_OWN_TAB)
            .await?
            .value
            .clone();

        let acted = run_in(&service, "task-mine", SCRIPT_ACTS_ON_OTHER_TABS).await?;
        assert_eq!(acted.status, ReplyStatus::Ok, "{acted:?}");
        assert_eq!(
            next_page(&service, "task-mine").await?,
            mine,
            "its own tab, though its script last acted on another task's tab and the New Tab"
        );
        assert_eq!(next_page(&service, "task-theirs").await?, theirs);
        Ok(())
    })
}

#[test]
fn a_task_whose_tab_closed_gets_a_new_tab_not_a_neighbours() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let service = rig.run_service(GRACE);
        let new_tab = rig.owner_tab("chrome://newtab/").await?;
        let mine = run_in(&service, "task-mine", OPEN_OWN_TAB)
            .await?
            .value
            .clone();
        let theirs = run_in(&service, "task-theirs", OPEN_OWN_TAB)
            .await?
            .value
            .clone();
        let waited = run_in(&service, "task-mine", NEO_READS_EVERY_TAB).await?;
        assert_eq!(waited.status, ReplyStatus::Ok, "{waited:?}");

        let tab = TabId(mine.as_i64().ok_or("a tab id")?);
        assert!(rig.fake.close_tab(tab), "the owner closes the task's tab");
        within(Duration::from_secs(5), async {
            while rig.tabs.is_open(tab) {
                time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await?;

        assert_eq!(
            next_page(&service, "task-mine").await?,
            Value::Null,
            "no tab yet: not {theirs} or the New Tab {}",
            new_tab.tab.0
        );
        let fresh = run_in(&service, "task-mine", OPEN_OWN_TAB)
            .await?
            .value
            .clone();
        for neighbour in [&mine, &theirs, &json!(new_tab.tab.0)] {
            assert_ne!(&fresh, neighbour, "its first act opens a new tab");
        }
        Ok(())
    })
}

/// Opens a second tab in the run's own task, acts on it and returns it.
const OPEN_SECOND_TAB: &str = r"
    const second = await context.newPage();
    return (await __neo.invoke('test.touch', { page: second })).tab;";

#[test]
fn after_a_restart_a_task_never_takes_a_tab_a_task_it_picked_opened() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let service = rig.run_service(GRACE);
        let mine = run_in(&service, "task-a", OPEN_OWN_TAB)
            .await?
            .value
            .clone();
        // The host task's run picks another task; the tab it opens then is that task's.
        let picked = run_in(
            &service,
            "task-a",
            r"
            await neo.createTask('picked');
            const theirs = await context.newPage();
            await __neo.invoke('test.touch', { page: theirs });
            return { tab: theirs.tabId, owner: theirs.taskId };",
        )
        .await?;
        assert_eq!(picked.status, ReplyStatus::Ok, "{picked:?}");
        assert_ne!(picked.value["owner"], json!("task-a"), "{picked:?}");
        rig.sink.flush().await?;

        let restarted = rig.restarted_service(GRACE).await?;
        assert_eq!(
            next_page(&restarted, "task-a").await?,
            mine,
            "its own tab, not {} that the task it picked opened and its script acted on last",
            picked.value["tab"]
        );
        Ok(())
    })
}

#[test]
fn after_a_restart_every_surviving_tab_of_a_task_is_its_own_again() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let service = rig.run_service(GRACE);
        let first = run_in(&service, "task-a", OPEN_OWN_TAB)
            .await?
            .value
            .clone();
        let second = run_in(&service, "task-a", OPEN_SECOND_TAB)
            .await?
            .value
            .clone();
        rig.sink.flush().await?;

        let restarted = rig.restarted_service(GRACE).await?;
        assert_eq!(
            next_page(&restarted, "task-a").await?,
            second,
            "its last act"
        );
        let acted = run_in(
            &restarted,
            "task-a",
            &format!(
                "const first = context.pages().find((q) => q.tabId === {first});\n\
                 await __neo.invoke('test.touch', {{ page: first }});\nreturn first.taskId;"
            ),
        )
        .await?;
        assert_eq!(acted.value, json!("task-a"), "{acted:?}");
        assert_eq!(
            next_page(&restarted, "task-a").await?,
            first,
            "an act on its other surviving tab counts: that tab is the task's again"
        );
        Ok(())
    })
}

#[test]
fn after_a_restart_a_task_never_takes_a_tab_a_task_it_named_opened() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let service = rig.run_service(GRACE);
        let mine = run_in(&service, "task-a", OPEN_OWN_TAB)
            .await?
            .value
            .clone();
        // Created in the host task's own runs, so the task is in its family and, under task
        // scope, its runs may open in it.
        let created = run_in(
            &service,
            "task-a",
            "return (await neo.createTask('named')).id;",
        )
        .await?;
        let named = created.value.as_str().ok_or("a task id")?.to_owned();
        // No pick: the host task's script opens a tab in the task it names. The open is a
        // child of `task.newPage` in the host task's run, and the tab is the named task's.
        let opened = run_in(
            &service,
            "task-a",
            &format!(
                "const {{ page: theirs }} = await __neo.invoke('task.newPage', {{ task: {named:?} }});\n\
                 await __neo.invoke('test.touch', {{ page: theirs }});\n\
                 return {{ tab: theirs.tabId, owner: theirs.taskId }};"
            ),
        )
        .await?;
        assert_eq!(opened.status, ReplyStatus::Ok, "{opened:?}");
        assert_eq!(
            opened.value["owner"],
            json!(named),
            "the named task's tab: {opened:?}"
        );
        assert_eq!(
            next_page(&service, "task-a").await?,
            mine,
            "and not the host task's page"
        );
        rig.sink.flush().await?;

        let restarted = rig.restarted_service(GRACE).await?;
        assert_eq!(
            next_page(&restarted, "task-a").await?,
            mine,
            "after a restart too: not {}, which the task it named opened",
            opened.value["tab"]
        );
        Ok(())
    })
}

#[test]
fn after_a_restart_a_tasks_popups_and_the_tasks_it_created_keep_their_tabs() -> Result<(), TestError>
{
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let service = rig.run_service(GRACE);
        let mine = run_in(&service, "task-a", OPEN_OWN_TAB)
            .await?
            .value
            .clone();
        let opener = TabId(mine.as_i64().ok_or("a tab id")?);
        let task_a = TaskId::parse("task-a")?;
        // The task's page opens a popup, which joins the opener's task.
        let popup = rig.fake.open_popup(opener, "https://popup.example/");
        within(Duration::from_secs(5), async {
            while rig.tabs.owner(popup).as_ref() != Some(&task_a) {
                time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await?;
        // The task's run creates a task and opens a tab in it.
        let created = run_in(
            &service,
            "task-a",
            r"
            const child = await __neo.invoke('neo.createTask', { name: 'child' });
            const { page: tab } = await __neo.invoke('task.newPage', { task: child.id });
            await __neo.invoke('test.touch', { page: tab });
            return { id: child.id, tab: tab.tabId };",
        )
        .await?;
        assert_eq!(created.status, ReplyStatus::Ok, "{created:?}");
        let child = created.value["id"].as_str().ok_or("a task id")?.to_owned();

        let restarted = rig.restarted_service(GRACE).await?;
        let listed = run_in(
            &restarted,
            "task-a",
            "return context.pages().map((tab) => [tab.tabId, tab.taskId]);",
        )
        .await?;
        assert_eq!(listed.status, ReplyStatus::Ok, "{listed:?}");
        let listed = listed.value.as_array().ok_or("a listing")?;
        for (tab, task) in [
            (mine.clone(), json!("task-a")),
            (json!(popup.0), json!("task-a")),
            (created.value["tab"].clone(), json!(child)),
        ] {
            assert!(
                listed.contains(&json!([tab, task])),
                "{tab} is {task}'s again: {listed:?}"
            );
        }
        let fetched = run_in(
            &restarted,
            "task-a",
            &format!("return (await __neo.invoke('neo.task', {{ id: {child:?} }})).id;"),
        )
        .await?;
        assert_eq!(
            fetched.value,
            json!(child),
            "the task a run created is still there to continue: {fetched:?}"
        );
        assert_eq!(
            next_page(&restarted, "task-a").await?,
            mine,
            "and the host's task starts on its own page, not its popup"
        );
        Ok(())
    })
}

/// Under the `task` tab scope, the default, a request without a task never repeats a run that
/// was bound to a task: it replays only a run without one. Each reply says which tabs its run saw.
#[test]
fn under_task_scope_a_request_without_a_task_repeats_only_a_run_without_one()
-> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let service = rig.run_service(GRACE);
        let code = "return Math.random();";
        let tasked = service
            .run(request(code, meta(Some("call-9"), Some("task-a"))?)?)
            .await;
        assert_eq!(tasked.tabs_scope, RunTabsScope::Task, "bound to its task");
        let untasked = service
            .run(request(code, meta(Some("call-9"), None)?)?)
            .await;
        assert_ne!(
            untasked.id, tasked.id,
            "it never replays the reply of a run bound to a task"
        );
        assert_eq!(untasked.tabs_scope, RunTabsScope::Browser, "not bound");
        let again = service
            .run(request(code, meta(Some("call-9"), None)?)?)
            .await;
        assert_eq!(again.id, untasked.id, "it repeats the run without a task");
        assert_eq!(runs_of(&rig, "call-9").await?.len(), 2);
        Ok(())
    })
}

#[test]
fn a_run_after_a_restart_starts_once_its_task_has_its_tabs_back() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let service = rig.run_service(GRACE);
        let mine = run_in(&service, "task-a", OPEN_OWN_TAB)
            .await?
            .value
            .clone();
        let (restarted, restore) = rig.restart(GRACE).await?;
        let waiting = tokio::spawn({
            let restarted = Arc::clone(&restarted);
            async move { next_page(&restarted, "task-a").await }
        });
        time::sleep(Duration::from_millis(300)).await;
        assert!(
            !waiting.is_finished(),
            "the run waits for the book to take its tabs back"
        );
        restore.begin();
        let page = within(Duration::from_secs(10), waiting).await???;
        assert_eq!(page, mine, "its own tab, not a fresh one");
        Ok(())
    })
}

/// Under the `task` tab scope, the default, a host task's run keeps to its own tabs: the user's
/// tab is refused with `page_not_in_task`, and never taken. A run without a task cannot fetch
/// the host's task: it answers as a missing one. A refused call says the tabs it would have seen.
#[test]
fn under_task_scope_a_host_task_keeps_to_its_own_tabs() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let service = rig.run_service(GRACE);
        let first = service
            .run(request(
                "return (await __neo.invoke('test.touch', { page })).tab;",
                meta(None, Some("host-task"))?,
            )?)
            .await;
        assert_eq!(first.status, ReplyStatus::Ok, "{first:?}");
        assert_eq!(first.tabs_scope, RunTabsScope::Task);
        let fetched = service
            .run(request(
                "return await __neo.invoke('neo.task', { id: 'host-task' });",
                meta(None, None)?,
            )?)
            .await;
        assert_eq!(
            fetched.error.as_ref().map(|error| error.code.as_str()),
            Some("task_not_found"),
            "a run without a task never takes over a host's task: {fetched:?}"
        );
        assert_eq!(fetched.tabs_scope, RunTabsScope::Browser);
        let other = rig.owner_tab("https://other.example/").await?;
        let touched = service.run(request(
            &format!("return await __neo.invoke('test.touch', {{ page: {{ '$neo': 'page', tab: {} }} }});", other.tab.0),
            meta(None, Some("host-task"))?,
        )?).await;
        assert_eq!(
            touched.error.as_ref().map(|error| error.code.as_str()),
            Some("page_not_in_task"),
            "{touched:?}"
        );
        assert_eq!(rig.tabs.owner(other.tab), None, "never taken");
        let refused = service.refuse(
            String::new(),
            meta(None, Some("host-task"))?,
            &OperationError::host(ErrorCode::INVALID_META, "refused for the test"),
        );
        assert_eq!(
            refused.tabs_scope,
            RunTabsScope::Task,
            "a refused call says what its run would have seen"
        );
        Ok(())
    })
}

/// Access is fixed on the run, including replies produced outside normal script completion.
#[test]
fn read_only_access_survives_success_failure_timeout_refusal_and_crash() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let service = rig.run_service(GRACE);
        let read = |id: &str| -> Result<RunMeta, TestError> {
            Ok(RunMeta {
                access: Some(RunAccess::Read),
                ..meta(Some(id), None)?
            })
        };
        for (id, code, status) in [
            ("read-ok", "return 7;", ReplyStatus::Ok),
            (
                "read-error",
                "throw new Error('failed');",
                ReplyStatus::Error,
            ),
            (
                "read-refused",
                "await page.click('button');",
                ReplyStatus::Error,
            ),
        ] {
            let reply = service.run(request(code, read(id)?)?).await;
            assert_eq!(reply.status, status, "{reply:?}");
            assert_eq!(reply.access, Some(RunAccess::Read));
            assert_eq!(
                runs_of(&rig, id).await?.first().and_then(|run| run.access),
                Some(RunAccess::Read)
            );
        }
        let mut timed = request("await new Promise(() => {});", read("read-timeout")?)?;
        timed.timeout = RunTimeout::from_millis(Some(100))?;
        let timed = service.run(timed).await;
        assert_eq!(timed.status, ReplyStatus::Timeout);
        assert_eq!(timed.access, Some(RunAccess::Read));
        let error = OperationError::script(ErrorCode::INVALID_INPUT, "code must be a string");
        let refused = service.refuse(String::new(), read("read-invalid")?, &error);
        assert_eq!(refused.access, Some(RunAccess::Read));
        service.crash_next_run();
        let crashed = service
            .run(request("return 1;", read("read-crash")?)?)
            .await;
        assert_eq!(crashed.status, ReplyStatus::Error);
        assert_eq!(crashed.access, Some(RunAccess::Read));
        for reply in [&timed, &refused, &crashed] {
            rig.sink.flush().await?;
            let summary = rig
                .store
                .run_summary(reply.id)
                .await?
                .ok_or("run summary")?;
            assert_eq!(summary.access, Some(RunAccess::Read), "{summary:?}");
        }
        rig.fake.drop_connection();
        let unavailable = service
            .run(request("return 1;", read("read-offline")?)?)
            .await;
        assert_eq!(error_of(&unavailable)?.code, "browser_unavailable");
        assert_eq!(unavailable.access, Some(RunAccess::Read));
        rig.sink.flush().await?;
        assert_eq!(
            rig.store
                .run_summary(unavailable.id)
                .await?
                .and_then(|run| run.access),
            Some(RunAccess::Read)
        );
        Ok(())
    })
}

#[test]
fn read_only_access_survives_cancellation() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let service = rig.run_service(GRACE);
        let run = request(
            "await __neo.invoke('test.gate', {}); await new Promise(() => {});",
            RunMeta {
                access: Some(RunAccess::Read),
                ..meta(Some("read-cancel"), None)?
            },
        )?;
        let pending = tokio::spawn(async move { service.run(run).await });
        within(Duration::from_secs(5), rig.gate.wait()).await?;
        rig.shutdown.cancel();
        let reply = within(Duration::from_secs(5), pending).await??;
        assert_eq!(reply.status, ReplyStatus::Cancelled);
        assert_eq!(reply.access, Some(RunAccess::Read));
        assert_eq!(
            runs_of(&rig, "read-cancel")
                .await?
                .first()
                .and_then(|run| run.access),
            Some(RunAccess::Read)
        );
        Ok(())
    })
}

#[test]
fn a_request_repeat_returns_original_access_in_memory_and_after_restart() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        for (id, original, repeated) in [
            ("normal-first", None, Some(RunAccess::Read)),
            ("read-first", Some(RunAccess::Read), None),
        ] {
            let original_meta = RunMeta {
                access: original,
                ..meta(Some(id), None)?
            };
            let repeat_meta = RunMeta {
                access: repeated,
                ..meta(Some(id), None)?
            };
            let service = rig.run_service(GRACE);
            let first = service.run(request("return 7;", original_meta)?).await;
            let again = service
                .run(request("return 99;", repeat_meta.clone())?)
                .await;
            assert_eq!(serde_json::to_vec(&*again)?, serde_json::to_vec(&*first)?);
            rig.sink.flush().await?;
            let replay = rig
                .restarted_service(GRACE)
                .await?
                .run(request("return 99;", repeat_meta)?)
                .await;
            assert_eq!(
                serde_json::to_vec(&*replay)?,
                serde_json::to_vec(&*first)?,
                "a retry's new restriction must never relabel the run that answered it"
            );
            assert_eq!(replay.access, original);
        }
        Ok(())
    })
}

#[test]
fn a_join_with_different_access_keeps_the_first_handles_reply() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let ledger =
            RequestLedger::new(rig.store.clone(), rig.sink.clone(), LedgerLimits::default());
        for (id, access) in [("join-normal", None), ("join-read", Some(RunAccess::Read))] {
            let first = RunHandle::new(RunId::new(), GRACE, access);
            let first_meta = RunMeta {
                access,
                ..meta(Some(id), None)?
            };
            let Admission::Fresh(ticket) =
                ledger.admit(&first_meta, &first, TabsScope::Browser).await
            else {
                return Err("a new request runs".into());
            };
            let other = if access.is_none() {
                Some(RunAccess::Read)
            } else {
                None
            };
            let repeated = RunHandle::new(RunId::new(), GRACE, other);
            let repeated_meta = RunMeta {
                access: other,
                ..meta(Some(id), None)?
            };
            let Admission::Join(joined) = ledger
                .admit(&repeated_meta, &repeated, TabsScope::Browser)
                .await
            else {
                return Err("the in-flight repeat must join".into());
            };
            let reply = Arc::new(first.crashed());
            ticket.finish(Arc::clone(&reply));
            assert_eq!(*joined.reply().await, *reply);
            assert_eq!(reply.access, access);
        }
        Ok(())
    })
}

/// A fixture progress witness, not a product latency budget: the competing observation is
/// held until this run answers, so waiting on it cannot succeed even on a fast machine.
const CRASH_REFUSAL_WATCHDOG: Duration = Duration::from_secs(30);

#[test]
#[expect(
    clippy::await_holding_invalid_type,
    reason = "the test deliberately stalls an existing observation turn to prove a crash refusal never waits for it"
)]
fn target_crashed_unsent_refusal_does_not_wait_for_page_observation() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let service = rig.run_service(GRACE);
        let pending = caller(
            &service,
            request(
                r"
            await __neo.invoke('test.touch', { page });
            await __neo.invoke('test.gate', {});
            await __neo.invoke('test.gate', {});
            await __neo.invoke('test.crashed', { page });
        ",
                RunMeta::default(),
            )?,
        );
        rig.gate.wait().await;
        // A different operation may own an observation turn while its event fence stalls.
        // An unsent crash has no payload or page facts to order behind that turn.
        let held = rig.dispatcher.observer().hold().await;
        rig.gate.wait().await;
        let result = time::timeout(CRASH_REFUSAL_WATCHDOG, pending).await;
        drop(held);
        let failed = result.map_err(|elapsed| {
            format!("cached-crash refusal stalled behind page observation: {elapsed}")
        })??;
        assert_eq!(
            error_of(&failed)?.diagnostic_code,
            Some(DiagnosticCode::TargetCrashed)
        );
        assert_eq!(error_of(&failed)?.delivery, Some(ReplyDelivery::NotSent));
        Ok(())
    })
}

/// Timing benchmark for concurrent `run` bursts at 1, 2, 4, 8 and 16 callers, with and without
/// `requestId`s. Each sample is one burst from cold realms (the service keeps its two-realm warm
/// pool); the median of five samples is printed per size. Pin the process to one CPU when
/// comparing numbers (`taskset -c 0`).
#[test]
#[ignore = "concurrency timing benchmark; run with --ignored --nocapture"]
fn concurrent_run_burst_benchmark() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        rig.owner_tab("https://bench.example/").await?;
        let service = rig.run_service(GRACE);
        service.warm_realms();
        time::sleep(Duration::from_millis(300)).await;
        let sizes = [1_usize, 2, 4, 8, 16];
        let rounds = 5_usize;
        for tagged in [true, false] {
            for n in sizes {
                let mut samples = Vec::with_capacity(rounds);
                for round in 0..rounds {
                    let mut requests = Vec::with_capacity(n);
                    for index in 0..n {
                        let id = format!("burst-{tagged}-{n}-{round}-{index}");
                        let meta = if tagged {
                            meta(Some(&id), None)?
                        } else {
                            meta(None, None)?
                        };
                        requests.push(request("return 1;", meta)?);
                    }
                    let started = time::Instant::now();
                    let mut set = task::JoinSet::new();
                    for call in requests {
                        let service = Arc::clone(&service);
                        set.spawn(async move { service.run(call).await });
                    }
                    while let Some(joined) = set.join_next().await {
                        let reply = joined?;
                        assert!(reply.error.is_none(), "{reply:?}");
                    }
                    samples.push(started.elapsed());
                }
                samples.sort();
                eprintln!(
                    "BENCH n={n:2} requestIds={tagged:<5} median={:?} samples={samples:?}",
                    samples[rounds / 2]
                );
            }
            rig.sink.flush().await?;
            time::sleep(Duration::from_millis(50)).await;
        }
        Ok(())
    })
}

/// Timing benchmark for a burst of finished `requestId` runs sharing one ledger: admission,
/// finish, and the time until every background confirmation has moved memory to the store.
/// Prints median admission+finish and total (including confirmations) for 1, 2, 4, 8 and 16
/// concurrent runs.
#[test]
#[ignore = "concurrency timing benchmark; run with --ignored --nocapture"]
fn request_ledger_confirmation_burst_benchmark() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let sizes = [1_usize, 2, 4, 8, 16];
        let rounds = 5_usize;
        for n in sizes {
            let mut finish_samples = Vec::with_capacity(rounds);
            let mut total_samples = Vec::with_capacity(rounds);
            for round in 0..rounds {
                let ledger = RequestLedger::new(
                    rig.store.clone(),
                    rig.sink.clone(),
                    LedgerLimits::default(),
                );
                let started = time::Instant::now();
                let mut set = task::JoinSet::new();
                for index in 0..n {
                    let id = format!("ledger-{n}-{round}-{index}");
                    let ledger = Arc::clone(&ledger);
                    let sink = rig.sink.clone();
                    set.spawn(async move {
                        let handle = RunHandle::new(RunId::new(), Duration::ZERO, None);
                        let request_id = RequestId::parse(&id)?;
                        let Admission::Fresh(ticket) = ledger
                            .admit(&meta(Some(&id), None)?, &handle, TabsScope::Task)
                            .await
                        else {
                            return Err(format!("{id} is new, so it runs").into());
                        };
                        sink.run_started(RunStarted {
                            id: handle.id(),
                            code: "return 1;".to_owned(),
                            request_id: Some(request_id.clone()),
                            task_id: None,
                            host_data: None,
                            tabs_scope: RunTabsScope::Browser,
                            access: None,
                            at: EpochMillis::now(),
                        });
                        let reply = Arc::new(RunReply {
                            blobs: Arc::default(),
                            page_states: Arc::default(),
                            tasks: Vec::new(),
                            id: handle.id(),
                            status: ReplyStatus::Ok,
                            effects: ReplyEffects::None,
                            value: json!(1),
                            error: None,
                            logs: Vec::new(),
                            logs_dropped: 0,
                            unknown: Vec::new(),
                            not_awaited: Vec::new(),
                            tips: Vec::new(),
                            tabs_scope: RunTabsScope::Browser,
                            access: None,
                        });
                        let end = reply.trace_end(Some(&request_id));
                        sink.run_ended(RunEnded {
                            id: handle.id(),
                            status: end.status,
                            error: end.error,
                            result: end.result,
                            replay: end.replay,
                            at: EpochMillis::now(),
                        });
                        ticket.finish(Arc::clone(&reply));
                        Ok::<(), TestError>(())
                    });
                }
                while let Some(joined) = set.join_next().await {
                    joined??;
                }
                finish_samples.push(started.elapsed());
                ledger.wait_confirmations().await;
                total_samples.push(started.elapsed());
            }
            finish_samples.sort();
            total_samples.sort();
            eprintln!(
                "LEDGER n={n:2} finish_median={:?} total_median={:?} finishes={finish_samples:?} totals={total_samples:?}",
                finish_samples[rounds / 2],
                total_samples[rounds / 2]
            );
        }
        Ok(())
    })
}

/// Eight runs at once each write a marker into their own realm, wait, and return it: the
/// markers must not cross realms, and every caller must get its own reply.
#[test]
fn concurrent_runs_have_isolated_realms_and_all_finish() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        rig.owner_tab("https://parallel.example/").await?;
        let service = rig.run_service(GRACE);
        service.warm_realms();
        let mut set = task::JoinSet::new();
        for index in 0..8_usize {
            let service = Arc::clone(&service);
            let request = request(
                &format!(
                    "globalThis.__parallel = {index}; \
                     await new Promise((resolve) => setTimeout(resolve, 30)); \
                     return globalThis.__parallel;"
                ),
                meta(Some(&format!("parallel-{index}")), None)?,
            )?;
            set.spawn(async move { (index, service.run(request).await) });
        }
        let mut ids = HashSet::new();
        while let Some(joined) = set.join_next().await {
            let (index, reply) = joined?;
            assert!(reply.error.is_none(), "{index}: {reply:?}");
            assert_eq!(reply.value, json!(index), "each realm sees its own marker");
            assert!(ids.insert(reply.id), "every call has its own run id");
        }
        assert_eq!(ids.len(), 8);
        for index in 0..8_usize {
            let id = format!("parallel-{index}");
            let runs = runs_of(&rig, &id).await?;
            assert_eq!(runs.len(), 1, "{id} ran once");
            assert_eq!(runs[0].status, RunStatus::Ok);
        }
        Ok(())
    })
}

/// One caller's deadline stops only that run; a sibling started alongside it finishes.
#[test]
fn a_deadline_stops_only_its_own_run() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let service = rig.run_service(GRACE);
        let mut short = request(
            "await new Promise((resolve) => setTimeout(resolve, 5000)); return 1;",
            meta(Some("deadline-short"), None)?,
        )?;
        short.timeout = RunTimeout::from_millis(Some(30))?;
        let long = request(
            "await new Promise((resolve) => setTimeout(resolve, 60)); return 2;",
            meta(Some("deadline-long"), None)?,
        )?;
        let short_call = caller(&service, short);
        let long_call = caller(&service, long);
        let timed_out = short_call.await?;
        let finished = long_call.await?;
        assert_eq!(finished.status, ReplyStatus::Ok, "{finished:?}");
        assert_eq!(finished.value, json!(2));
        assert_eq!(timed_out.status, ReplyStatus::Timeout, "{timed_out:?}");
        let error = error_of(&timed_out)?;
        assert_eq!(error.code, "run_timeout");
        assert_eq!(error.stage, Some(RunStage::Script));
        assert_eq!(error.retry_after_ms, Some(1000));
        Ok(())
    })
}

/// Concurrent calls repeating one request id join the one run and all get its reply.
#[test]
fn concurrent_repeats_of_one_request_id_join_a_single_run() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let service = rig.run_service(GRACE);
        let code = "await new Promise((resolve) => setTimeout(resolve, 80)); return Math.random();";
        let mut set = task::JoinSet::new();
        for _ in 0..8_usize {
            let service = Arc::clone(&service);
            let request = request(code, meta(Some("joined-burst"), None)?)?;
            set.spawn(async move { service.run(request).await });
        }
        let mut first: Option<Arc<RunReply>> = None;
        while let Some(joined) = set.join_next().await {
            let reply = joined?;
            assert_eq!(reply.status, ReplyStatus::Ok, "{reply:?}");
            match &first {
                None => first = Some(reply),
                Some(first) => assert_eq!(&*reply, &**first, "every repeat sees the first reply"),
            }
        }
        assert_eq!(runs_of(&rig, "joined-burst").await?.len(), 1, "it ran once");
        Ok(())
    })
}

/// A burst of finished runs queues behind one confirmation drain, flushes once, and leaves every
/// request id replayable from the store rather than each spawning its own flush.
#[test]
fn finished_runs_confirm_together_in_one_flush() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let ledger =
            RequestLedger::new(rig.store.clone(), rig.sink.clone(), LedgerLimits::default());
        let (reached, resume) = ledger.pause_next_confirmation();
        let mut reached = Some(reached);
        let mut finished = Vec::new();
        let count = 12_usize;
        for index in 0..count {
            let id = format!("confirm-burst-{index}");
            let handle = RunHandle::new(RunId::new(), Duration::ZERO, None);
            let request_id = RequestId::parse(&id)?;
            let Admission::Fresh(ticket) = ledger
                .admit(&meta(Some(&id), None)?, &handle, TabsScope::Task)
                .await
            else {
                return Err(format!("{id} is new, so it runs").into());
            };
            rig.sink.run_started(RunStarted {
                id: handle.id(),
                code: "return 1;".to_owned(),
                request_id: Some(request_id.clone()),
                task_id: None,
                host_data: None,
                tabs_scope: RunTabsScope::Browser,
                access: None,
                at: EpochMillis::now(),
            });
            let reply = Arc::new(RunReply {
                blobs: Arc::default(),
                page_states: Arc::default(),
                tasks: Vec::new(),
                id: handle.id(),
                status: ReplyStatus::Ok,
                effects: ReplyEffects::None,
                value: json!(1),
                error: None,
                logs: Vec::new(),
                logs_dropped: 0,
                unknown: Vec::new(),
                not_awaited: Vec::new(),
                tips: Vec::new(),
                tabs_scope: RunTabsScope::Browser,
                access: None,
            });
            let end = reply.trace_end(Some(&request_id));
            rig.sink.run_ended(RunEnded {
                id: handle.id(),
                status: end.status,
                error: end.error,
                result: end.result,
                replay: end.replay,
                at: EpochMillis::now(),
            });
            finished.push((id, handle.id()));
            ticket.finish(reply);
            if index == 0 {
                // The first finish spawns the drainer, which parks at the pause; wait until it
                // is there before queueing the rest, so all of them share its first batch.
                reached
                    .take()
                    .ok_or("the pause is awaited once")?
                    .await
                    .map_err(|_| "the drainer reached its pause")?;
            }
        }
        resume.send(()).map_err(|()| "resume the paused drainer")?;
        ledger.wait_confirmations().await;
        assert_eq!(ledger.confirm_flushes(), 1, "12 runs share one flush");
        for (id, run) in finished {
            match admit(&ledger, &id).await? {
                Admission::Replay(first) => assert_eq!(first.id, run),
                Admission::Duplicate(first) => assert_eq!(first, run),
                _ => return Err(format!("{id} must not run again after confirmation").into()),
            }
        }
        Ok(())
    })
}

/// Stage and retry hints appear only on failures, and refusals name their stage.
#[test]
fn failure_metadata_names_the_stage_and_a_retry_hint() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let service = rig.run_service(GRACE);
        let script = service
            .run(request(
                "throw new Error('boom');",
                meta(Some("stage-script"), None)?,
            )?)
            .await;
        let error = error_of(&script)?;
        assert_eq!(error.stage, Some(RunStage::Script));
        assert_eq!(error.retry_after_ms, None);
        let wire = serde_json::to_value(error)?;
        assert_eq!(wire["stage"], "script");
        assert!(wire.get("retryAfterMs").is_none());

        rig.fake.drop_connection();
        let unavailable = service
            .run(request("return 1;", meta(Some("stage-prepare"), None)?)?)
            .await;
        let error = error_of(&unavailable)?;
        assert_eq!(error.stage, Some(RunStage::Prepare));
        assert_eq!(error.retry_after_ms, Some(1000));
        let wire = serde_json::to_value(error)?;
        assert_eq!(wire["stage"], "prepare");
        assert_eq!(wire["retryAfterMs"], 1000);
        Ok(())
    })
}

/// Memory config for governor admission tests: one concurrent run, a known 1 GiB limit, and a
/// short queue timeout so BUSY refusals finish quickly.
fn governed_memory(
    policy: MemoryPolicy,
    max_concurrent: usize,
    queue_timeout_ms: u64,
) -> MemoryConfig {
    let mut config = MemoryConfig::default();
    config.limit_bytes = Some(1 << 30);
    config.policy = policy;
    config.max_concurrent = Some(max_concurrent);
    config.queue_timeout = Duration::from_millis(queue_timeout_ms);
    config.realm_pool_max_ready = 2;
    config.realm_min_ready = 1;
    config.sample_interval = Duration::from_secs(60);
    config
}

/// Replay config for ledger tests, with everything but the named bound unlimited.
fn replay_budget(mode: ReplayBudgetMode) -> ReplayBudgetConfig {
    let mut config = ReplayBudgetConfig::default();
    config.mode = mode;
    config.max_replay_replies = 0;
    config.max_replay_bytes = 0;
    config.confirm_queue_max = 0;
    config.kept_output_bytes = 0;
    config
}

async fn wait_for_ready_realms(
    service: &Arc<RunService>,
    expected: usize,
) -> Result<(), TestError> {
    within(Duration::from_secs(20), async {
        loop {
            if service.realms().stats().ready == expected {
                return Ok::<(), TestError>(());
            }
            time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await??;
    Ok(())
}

/// Admission checks the ledger before the memory governor: a repeat of a running request joins
/// its run even while the governor queue is occupied, and neither repeat takes a queue slot.
#[test]
fn admission_ledger_runs_before_the_memory_gate_and_repeats_never_queue() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let service = rig.run_service_with_config(
            GRACE,
            governed_memory(MemoryPolicy::Enforce, 1, 500),
            ReplayBudgetConfig::default(),
        );
        let held_code =
            "await __neo.invoke('test.gate', {}); await __neo.invoke('test.gate', {}); return 1;";
        let first = caller(
            &service,
            request(held_code, meta(Some("admission-a"), None)?)?,
        );
        within(Duration::from_secs(5), rig.gate.wait()).await?;
        let stats = service.governor().stats();
        assert_eq!(stats.active_runs, 1, "the held run holds the only permit");
        assert_eq!(stats.queued_runs, 0);

        let queued = caller(
            &service,
            request("return 2;", meta(Some("admission-b"), None)?)?,
        );
        within(Duration::from_secs(5), async {
            loop {
                if service.governor().stats().queued_runs == 1 {
                    return Ok::<(), TestError>(());
                }
                time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await??;
        assert!(
            !queued.is_finished(),
            "the fresh queued run waits for the permit"
        );

        // Repeat of the running request joins it; it must not be refused or add a waiter.
        let repeat_a = caller(
            &service,
            request(held_code, meta(Some("admission-a"), None)?)?,
        );
        // Repeat of the queued request also joins the pending run rather than queueing twice.
        let repeat_b = caller(
            &service,
            request("return 2;", meta(Some("admission-b"), None)?)?,
        );
        time::sleep(Duration::from_millis(80)).await;
        assert!(!repeat_a.is_finished() && !repeat_b.is_finished());
        assert_eq!(
            service.governor().stats().queued_runs,
            1,
            "joins never consume a queue slot"
        );
        assert_eq!(
            service.ledger().stats().entries,
            2,
            "one ledger entry per run"
        );

        within(Duration::from_secs(5), rig.gate.wait()).await?;
        let first_reply = within(Duration::from_secs(10), first).await??;
        let repeat_a_reply = within(Duration::from_secs(10), repeat_a).await??;
        let queued_reply = within(Duration::from_secs(10), queued).await??;
        let repeat_b_reply = within(Duration::from_secs(10), repeat_b).await??;
        assert_eq!(first_reply.status, ReplyStatus::Ok, "{first_reply:?}");
        assert_eq!(first_reply.value, json!(1));
        assert_eq!(repeat_a_reply.id, first_reply.id);
        assert_eq!(repeat_a_reply.value, first_reply.value);
        assert_eq!(queued_reply.status, ReplyStatus::Ok, "{queued_reply:?}");
        assert_eq!(queued_reply.value, json!(2));
        assert_eq!(repeat_b_reply.id, queued_reply.id);
        assert_eq!(repeat_b_reply.value, queued_reply.value);
        assert_eq!(service.governor().stats().active_runs, 0);
        assert_eq!(service.governor().stats().queued_runs, 0);
        Ok(())
    })
}

/// A queued fresh run whose wait outlives the timeout gets a typed retryable BUSY refusal, and
/// its request id is freed so the same id retries into a run rather than a duplicate.
#[test]
fn admission_busy_refusal_is_retryable_and_retries_the_same_request_id() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let service = rig.run_service_with_config(
            GRACE,
            governed_memory(MemoryPolicy::Enforce, 1, 40),
            ReplayBudgetConfig::default(),
        );
        let held_code =
            "await __neo.invoke('test.gate', {}); await __neo.invoke('test.gate', {}); return 1;";
        let held = caller(&service, request(held_code, RunMeta::default())?);
        within(Duration::from_secs(5), rig.gate.wait()).await?;

        let busy = service
            .run(request("return 42;", meta(Some("busy-retry"), None)?)?)
            .await;
        assert_eq!(busy.status, ReplyStatus::Error, "{busy:?}");
        let error = error_of(&busy)?;
        assert_eq!(error.code, "busy");
        assert_eq!(error.stage, Some(RunStage::Admission));
        assert!(error.retryable, "a full admission queue is transient");
        assert_eq!(error.retry_after_ms, Some(1000));
        assert!(error.message.contains("retryAfterMs"));

        // The refusal forgot the request id: repeating it while still blocked queues again and
        // is refused as busy, never as a duplicate.
        let second = service
            .run(request("return 42;", meta(Some("busy-retry"), None)?)?)
            .await;
        let second_error = error_of(&second)?;
        assert_eq!(second_error.code, "busy");
        assert_eq!(second_error.stage, Some(RunStage::Admission));
        assert!(second_error.retryable);
        assert!(service.governor().admission_counts()[2] >= 2);

        within(Duration::from_secs(5), rig.gate.wait()).await?;
        let held_reply = within(Duration::from_secs(10), held).await??;
        assert_eq!(held_reply.status, ReplyStatus::Ok, "{held_reply:?}");

        let retried = service
            .run(request("return 42;", meta(Some("busy-retry"), None)?)?)
            .await;
        assert_eq!(retried.status, ReplyStatus::Ok, "{retried:?}");
        assert_eq!(retried.value, json!(42));
        let runs = runs_of(&rig, "busy-retry").await?;
        assert_eq!(
            runs.len(),
            1,
            "only the successful retry recorded the request id"
        );
        assert_eq!(runs[0].status, RunStatus::Ok);
        Ok(())
    })
}

/// Critical pressure refuses a fresh run immediately as resource_exhausted with the retry
/// metadata, and frees its request id for the retry once pressure clears.
#[test]
fn admission_critical_refusal_is_retryable_resource_exhausted() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let service = rig.run_service_with_config(
            GRACE,
            governed_memory(MemoryPolicy::Enforce, 1, 40),
            ReplayBudgetConfig::default(),
        );
        service
            .governor()
            .force_pressure_for_test(PressureState::Critical);
        let refused = service
            .run(request("return 7;", meta(Some("critical-retry"), None)?)?)
            .await;
        assert_eq!(refused.status, ReplyStatus::Error, "{refused:?}");
        let error = error_of(&refused)?;
        assert_eq!(error.code, "resource_exhausted");
        assert_eq!(error.stage, Some(RunStage::Admission));
        assert!(error.retryable);
        assert_eq!(error.retry_after_ms, Some(1000));
        assert!(service.governor().admission_counts()[3] >= 1);

        service
            .governor()
            .force_pressure_for_test(PressureState::Normal);
        let retried = service
            .run(request("return 7;", meta(Some("critical-retry"), None)?)?)
            .await;
        assert_eq!(retried.status, ReplyStatus::Ok, "{retried:?}");
        assert_eq!(retried.value, json!(7));
        let runs = runs_of(&rig, "critical-retry").await?;
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].status, RunStatus::Ok);
        Ok(())
    })
}

/// Observe and off policies never queue or refuse a fresh run, even at Critical pressure with a
/// one-run concurrency budget configured.
#[test]
fn observe_and_off_policies_never_gate_or_queue() -> Result<(), TestError> {
    on_neo_runtime(async {
        for policy in [MemoryPolicy::Observe, MemoryPolicy::Off] {
            let rig = TestRig::new().await?;
            let service = rig.run_service_with_config(
                GRACE,
                governed_memory(policy, 1, 20),
                ReplayBudgetConfig::default(),
            );
            let held_code = "await __neo.invoke('test.gate', {}); await __neo.invoke('test.gate', {}); return 1;";
            let held = caller(&service, request(held_code, RunMeta::default())?);
            within(Duration::from_secs(5), rig.gate.wait()).await?;
            let fresh = service
                .run(request("return 9;", meta(Some("no-gate"), None)?)?)
                .await;
            assert_eq!(fresh.status, ReplyStatus::Ok, "{policy:?}: {fresh:?}");
            assert_eq!(fresh.value, json!(9));
            assert_eq!(service.governor().stats().queued_runs, 0);

            service
                .governor()
                .force_pressure_for_test(PressureState::Critical);
            let critical = service.run(request("return 10;", meta(None, None)?)?).await;
            assert_eq!(critical.status, ReplyStatus::Ok, "{policy:?}: {critical:?}");
            assert_eq!(critical.value, json!(10));
            let counts = service.governor().admission_counts();
            assert_eq!(counts[1], 0, "{policy:?}: nothing queued");
            assert_eq!(counts[2] + counts[3], 0, "{policy:?}: nothing refused");

            service
                .governor()
                .force_pressure_for_test(PressureState::Normal);
            within(Duration::from_secs(5), rig.gate.wait()).await?;
            let held_reply = within(Duration::from_secs(10), held).await??;
            assert_eq!(
                held_reply.status,
                ReplyStatus::Ok,
                "{policy:?}: {held_reply:?}"
            );
        }
        Ok(())
    })
}

/// Enforce pressure transitions trim the realm pool's ready realms and restore them when
/// normal returns; observe pressure transitions never touch the pool.
#[test]
fn pressure_transitions_trim_realm_pool_only_when_enforcing() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let enforcing = rig.run_service_with_config(
            GRACE,
            governed_memory(MemoryPolicy::Enforce, 1, 40),
            ReplayBudgetConfig::default(),
        );
        enforcing.warm_realms();
        wait_for_ready_realms(&enforcing, 2).await?;
        enforcing
            .governor()
            .force_pressure_for_test(PressureState::Pressure);
        within(Duration::from_secs(2), async {
            loop {
                if enforcing.realms().stats().ready == 1 {
                    return Ok::<(), TestError>(());
                }
                time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await??;
        enforcing
            .governor()
            .force_pressure_for_test(PressureState::Critical);
        within(Duration::from_secs(2), async {
            loop {
                if enforcing.realms().stats().ready == 0 {
                    return Ok::<(), TestError>(());
                }
                time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await??;
        assert_eq!(enforcing.realms().stats().ready, 0);
        enforcing
            .governor()
            .force_pressure_for_test(PressureState::Normal);
        wait_for_ready_realms(&enforcing, 2).await?;

        let observing = rig.run_service_with_config(
            GRACE,
            governed_memory(MemoryPolicy::Observe, 1, 40),
            ReplayBudgetConfig::default(),
        );
        observing.warm_realms();
        wait_for_ready_realms(&observing, 2).await?;
        observing
            .governor()
            .force_pressure_for_test(PressureState::Pressure);
        observing
            .governor()
            .force_pressure_for_test(PressureState::Critical);
        time::sleep(Duration::from_millis(100)).await;
        let stats = observing.realms().stats();
        assert_eq!(stats.ready, 2, "observe leaves ready realms untouched");
        assert_eq!(stats.target, 2, "observe leaves the warm target untouched");
        observing
            .governor()
            .force_pressure_for_test(PressureState::Normal);
        Ok(())
    })
}

/// Replay reply-count budget in enforce mode evicts the oldest retained replies to markers;
/// repeats then still answer from the store within the replay window.
#[test]
fn replay_budget_enforce_evicts_oldest_replies_and_store_still_replays() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let mut replay = replay_budget(ReplayBudgetMode::Enforce);
        replay.max_replay_replies = 2;
        let service = rig.run_service_with_config(GRACE, MemoryConfig::default(), replay);
        let (reached, resume) = service.ledger().pause_next_confirmation();
        let first_id;
        {
            let reply = service
                .run(request("return 1;", meta(Some("replay-1"), None)?)?)
                .await;
            assert_eq!(reply.status, ReplyStatus::Ok);
            first_id = reply.id;
        }
        within(Duration::from_secs(5), reached)
            .await?
            .map_err(|_| "confirmation drainer reached its pause")?;
        for index in 2..=4 {
            let reply = service
                .run(request(
                    &format!("return {index};"),
                    meta(Some(&format!("replay-{index}")), None)?,
                )?)
                .await;
            assert_eq!(reply.status, ReplyStatus::Ok, "{reply:?}");
        }
        let stats = service.ledger().stats();
        assert_eq!(
            stats.replay_replies, 2,
            "the budget bounds retained replies"
        );
        assert_eq!(stats.evicted, 2, "the two oldest replies became markers");
        assert!(stats.replay_bytes > 0);
        resume
            .send(())
            .map_err(|()| "resume confirmation drainer")?;
        service.ledger().wait_confirmations().await;
        rig.sink.flush().await?;
        let repeat = service
            .run(request("return 99;", meta(Some("replay-1"), None)?)?)
            .await;
        assert_eq!(repeat.status, ReplyStatus::Ok, "{repeat:?}");
        assert_eq!(
            repeat.id, first_id,
            "the repeat replays the first run, not a new one"
        );
        assert_eq!(repeat.value, json!(1));
        Ok(())
    })
}

/// Replay byte budget in enforce mode bounds retained reply bytes, evicting oldest first.
#[test]
fn replay_budget_enforce_bounds_reply_bytes() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let mut replay = replay_budget(ReplayBudgetMode::Enforce);
        replay.max_replay_bytes = 1300;
        let service = rig.run_service_with_config(GRACE, MemoryConfig::default(), replay);
        let (reached, resume) = service.ledger().pause_next_confirmation();
        let code = "return 'x'.repeat(400);";
        let first = service
            .run(request(code, meta(Some("bytes-1"), None)?)?)
            .await;
        assert_eq!(first.status, ReplyStatus::Ok);
        within(Duration::from_secs(5), reached)
            .await?
            .map_err(|_| "confirmation drainer reached its pause")?;
        for index in 2..=3 {
            let reply = service
                .run(request(code, meta(Some(&format!("bytes-{index}")), None)?)?)
                .await;
            assert_eq!(reply.status, ReplyStatus::Ok, "{reply:?}");
        }
        let stats = service.ledger().stats();
        assert!(
            stats.replay_replies <= 2,
            "oldest reply freed to stay in budget: {stats:?}"
        );
        assert!(
            stats.replay_bytes <= 1300,
            "retained bytes stay under the byte budget: {stats:?}"
        );
        assert!(
            stats.evicted >= 1,
            "at least one reply was evicted: {stats:?}"
        );
        resume
            .send(())
            .map_err(|()| "resume confirmation drainer")?;
        service.ledger().wait_confirmations().await;
        rig.sink.flush().await?;
        let repeat = service
            .run(request("return 0;", meta(Some("bytes-1"), None)?)?)
            .await;
        assert_eq!(repeat.status, ReplyStatus::Ok, "{repeat:?}");
        assert_eq!(repeat.id, first.id);
        Ok(())
    })
}

/// Observe and off replay budgets count would-be evictions without dropping anything, so
/// repeats keep answering from memory and retained replies stay above the configured bound.
#[test]
fn replay_budget_observe_and_off_only_count_would_evict() -> Result<(), TestError> {
    on_neo_runtime(async {
        for mode in [ReplayBudgetMode::Observe, ReplayBudgetMode::Off] {
            let rig = TestRig::new().await?;
            let mut replay = replay_budget(mode);
            replay.max_replay_replies = 1;
            let service = rig.run_service_with_config(GRACE, MemoryConfig::default(), replay);
            let (reached, resume) = service.ledger().pause_next_confirmation();
            let first = service
                .run(request("return 1;", meta(Some("would-1"), None)?)?)
                .await;
            assert_eq!(first.status, ReplyStatus::Ok);
            within(Duration::from_secs(5), reached)
                .await?
                .map_err(|_| "confirmation drainer reached its pause")?;
            for index in 2..=3 {
                let reply = service
                    .run(request(
                        &format!("return {index};"),
                        meta(Some(&format!("would-{index}")), None)?,
                    )?)
                    .await;
                assert_eq!(reply.status, ReplyStatus::Ok, "{reply:?}");
            }
            let stats = service.ledger().stats();
            assert_eq!(stats.replay_replies, 3, "{mode:?}: nothing evicted");
            assert_eq!(stats.evicted, 0, "{mode:?}: nothing evicted");
            assert!(
                stats.would_evict >= 2,
                "{mode:?}: would-be evictions counted: {stats:?}"
            );
            let repeat = service
                .run(request("return 0;", meta(Some("would-1"), None)?)?)
                .await;
            assert_eq!(repeat.status, ReplyStatus::Ok, "{mode:?}: {repeat:?}");
            assert_eq!(
                repeat.id, first.id,
                "{mode:?}: memory still replays the evicted candidate"
            );
            assert_eq!(repeat.value, json!(1));
            resume
                .send(())
                .map_err(|()| "resume confirmation drainer")?;
            service.ledger().wait_confirmations().await;
        }
        Ok(())
    })
}

/// The confirmation queue cap drops confirmations beyond the bound and refuses fresh request
/// ids with retryable BUSY until the queue drains; the same request id runs cleanly on retry.
#[test]
fn confirm_queue_cap_backpressures_fresh_runs_with_retryable_busy() -> Result<(), TestError> {
    on_neo_runtime(async {
        let rig = TestRig::new().await?;
        let mut replay = replay_budget(ReplayBudgetMode::Enforce);
        replay.confirm_queue_max = 1;
        let service = rig.run_service_with_config(GRACE, MemoryConfig::default(), replay);
        let (reached, resume) = service.ledger().pause_next_confirmation();
        let one = service
            .run(request("return 1;", meta(Some("confirm-1"), None)?)?)
            .await;
        assert_eq!(one.status, ReplyStatus::Ok, "{one:?}");
        within(Duration::from_secs(5), reached)
            .await?
            .map_err(|_| "confirmation drainer reached its pause")?;
        assert_eq!(service.ledger().stats().confirm_pending, 1);

        // With the cap full, a fresh request is refused before it claims its id: retryable BUSY
        // at the admission stage, and nothing recorded under that request id.
        let refused = service
            .run(request("return 2;", meta(Some("confirm-2"), None)?)?)
            .await;
        assert_eq!(refused.status, ReplyStatus::Error, "{refused:?}");
        let error = error_of(&refused)?;
        assert_eq!(error.code, "busy");
        assert_eq!(error.stage, Some(RunStage::Admission));
        assert!(error.retryable);
        assert_eq!(error.retry_after_ms, Some(1000));
        assert!(error.message.contains("confirmation queue is full"));
        assert!(
            runs_of(&rig, "confirm-2").await?.is_empty(),
            "the refused attempt never claimed the request id"
        );

        resume
            .send(())
            .map_err(|()| "resume confirmation drainer")?;
        service.ledger().wait_confirmations().await;
        assert_eq!(service.ledger().stats().confirm_pending, 0);
        let retried = service
            .run(request("return 2;", meta(Some("confirm-2"), None)?)?)
            .await;
        assert_eq!(retried.status, ReplyStatus::Ok, "{retried:?}");
        assert_eq!(retried.value, json!(2));
        let runs = runs_of(&rig, "confirm-2").await?;
        assert_eq!(
            runs.len(),
            1,
            "only the successful retry ran under the request id"
        );
        assert_eq!(runs[0].status, RunStatus::Ok);
        Ok(())
    })
}
