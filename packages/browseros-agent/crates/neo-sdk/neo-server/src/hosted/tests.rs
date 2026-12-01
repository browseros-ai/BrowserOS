//! Hosted lifecycle through the production stack and the existing fake CDP seam.

use std::error::Error;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::Poll;
use std::time::Duration;
use std::{fs, future, io};

use neo_telemetry::Telemetry;
use neo_trace::{RunId, RunStatus, TraceStore};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::time;

use super::hosted_stack::HostedStack;
use super::{HostedOptions, HostedRuntime};
use crate::browser::BrowserLink;
use crate::config::HostedMode;
use crate::test_rig::ManualClock;
use crate::test_support::FakeCdp;

/// Fixture persistence is readiness, not the product's one-second shutdown policy. Under
/// pool load SQLite may need longer; no run, action or production shutdown deadline changes.
const TRACE_READINESS_WATCHDOG: Duration = Duration::from_secs(30);

/// Consume a behavior fixture only after its finished runs are durable. Dropping the owned
/// runtime then cancels background work and releases its executor, including on an error.
async fn finish_fixture(runtime: HostedRuntime, stage: &str) -> Result<(), Box<dyn Error>> {
    time::timeout(TRACE_READINESS_WATCHDOG, runtime.settle_fixture_trace())
        .await
        .map_err(|error| {
            io::Error::new(
                io::ErrorKind::TimedOut,
                format!(
                    "hosted {stage}: trace flush exceeded {TRACE_READINESS_WATCHDOG:?}: {error}"
                ),
            )
        })??;
    Ok(())
}

async fn connect(dir: &TempDir, fake: Arc<FakeCdp>) -> Result<HostedRuntime, Box<dyn Error>> {
    Ok(HostedRuntime::start(
        HostedOptions {
            state_dir: dir.path().join("state"),
            read_dirs: None,
            execution_dir: Some(dir.path().join("profile/.browseros")),
            browseros_version: Some("0.52.1.1".to_owned()),
            hosted_mode: false,
        },
        move |native, tabs| {
            BrowserLink::start_with(native, tabs, move || future::ready(fake.connect()))
        },
    )
    .await?)
}

/// Uses the production stack on the caller's clock; other lifecycle tests retain the owned
/// executor. These tests must freeze the run deadline while observing an unpolled call.
async fn connect_stack(
    dir: &TempDir,
    fake: Arc<FakeCdp>,
) -> Result<Arc<HostedStack>, Box<dyn Error>> {
    Ok(HostedStack::start(
        HostedOptions {
            state_dir: dir.path().join("state"),
            read_dirs: None,
            execution_dir: Some(dir.path().join("profile/.browseros")),
            browseros_version: Some("0.52.1.1".to_owned()),
            hosted_mode: false,
        },
        move |native, tabs| {
            BrowserLink::start_with(native, tabs, move || future::ready(fake.connect()))
        },
    )
    .await?)
}

#[tokio::test]
async fn hosted_composition_registers_script_cdp_disabled() -> Result<(), Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let fake = FakeCdp::new();
    let runtime = connect(&dir, Arc::clone(&fake)).await?;
    let run = runtime.open_run(Duration::from_secs(10)).await?;
    let reply: Value = serde_json::from_str(
        &run.invoke(
            "neo.cdp".to_owned(),
            r#"{"method":"Browser.getWindows"}"#,
            "run:1:1",
        )
        .await,
    )?;
    assert_eq!(reply["err"]["owner"], "host");
    assert_eq!(reply["err"]["code"], "cdp_unavailable");
    assert_eq!(reply["err"]["delivery"], "not_sent");
    assert_eq!(
        fake.count("Browser.getWindows"),
        0,
        "the embedded composition never opts into raw CDP"
    );
    run.finish().await?;
    runtime.close().await?;
    Ok(())
}

#[tokio::test]
async fn open_invoke_finish_records_the_real_run() -> Result<(), Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let fake = FakeCdp::new();
    fake.open_tab("about:blank", "Launch tab");
    let runtime = connect(&dir, fake).await?;
    let run = runtime.open_run(Duration::from_secs(10)).await?;
    let init: Value = serde_json::from_str(run.init())?;
    assert!(
        init["page"].is_null(),
        "no previously touched tab, so the default page is lazy"
    );
    assert_eq!(
        init["pages"].as_array().map(Vec::len),
        Some(1),
        "init includes the owner's launch tab"
    );
    assert!(
        init["observed"]["seq"].is_u64(),
        "init carries the observation that orders its listing against later replies: {init}"
    );
    let opened: Value = serde_json::from_str(
        &run.invoke("context.newPage".to_owned(), "{}", "run:1:1")
            .await,
    )?;
    let page = opened["ok"]["page"].clone();
    assert_eq!(page["$neo"], "page", "the product returns a page brand");
    assert!(
        page["tab"].is_u64() && page.get("id").is_none(),
        "a page brand names its tab only: {page}"
    );
    let input = json!({ "page": page }).to_string();
    let closed: Value =
        serde_json::from_str(&run.invoke("page.close".to_owned(), &input, "").await)?;
    assert!(
        closed.get("ok").is_some(),
        "close uses the real registered method: {closed}"
    );
    run.log("info", "hosted log".to_owned());
    let reply: Value = serde_json::from_str(&run.finish().await?)?;
    assert_eq!(reply["status"], "ok");
    assert_eq!(reply["id"], run.id());
    runtime.close().await?;
    let store = TraceStore::open(&dir.path().join("state/claw-sdk/trace.db")).await?;
    let record = store
        .run(RunId::from_str(&run.id())?)
        .await?
        .ok_or("missing run record")?;
    assert_eq!(
        record.summary.status,
        RunStatus::Ok,
        "finish flushes a completed run"
    );
    Ok(())
}

#[tokio::test]
async fn concurrent_finish_and_close_are_idempotent() -> Result<(), Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let runtime = connect(&dir, FakeCdp::new()).await?;
    let run = runtime.open_run(Duration::from_secs(10)).await?;
    let (first, second) = tokio::join!(run.finish(), run.finish());
    assert_eq!(first?, second?, "every waiter receives the same end");
    let (first, second) = tokio::join!(runtime.close(), runtime.close());
    first?;
    second?;
    assert!(
        runtime.open_run(Duration::from_secs(1)).await.is_err(),
        "closed hosts admit no runs"
    );
    Ok(())
}

#[tokio::test]
async fn deadline_stops_a_pending_call_and_sleep() -> Result<(), Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let fake = FakeCdp::new();
    fake.hang("Browser.createTab");
    let runtime = connect(&dir, fake).await?;
    let run = runtime.open_run(Duration::from_millis(100)).await?;
    let call = run.invoke("context.newPage".to_owned(), "{}", "");
    let (envelope, ()) = time::timeout(Duration::from_secs(5), async {
        tokio::join!(call, run.sleep(60_000.0))
    })
    .await?;
    let envelope: Value = serde_json::from_str(&envelope)?;
    assert_eq!(envelope["err"]["code"], "run_timeout");
    let reply: Value = serde_json::from_str(&run.finish().await?)?;
    assert_eq!(
        reply["status"], "timeout",
        "finish cannot overwrite the deadline's cause"
    );
    runtime.close().await?;
    Ok(())
}

#[tokio::test]
async fn admission_precedes_poll_and_finish_drains_a_call_in_flight() -> Result<(), Box<dyn Error>>
{
    let dir = tempfile::tempdir()?;
    let fake = FakeCdp::new();
    fake.hang("Browser.createTab");
    let stack = connect_stack(&dir, Arc::clone(&fake)).await?;
    let clock = ManualClock::pause();
    let run = stack.open_run(Duration::from_secs(10)).await?;
    // Do not poll the returned future: the bridge must have already admitted and spawned it.
    let mut call = Box::pin(run.invoke("context.newPage".to_owned(), "{}", "run:1:1"));
    fake.received("Browser.createTab").await?;
    let reply: Value = serde_json::from_str(&run.finish().await?)?;
    let Poll::Ready(answer) = futures_util::poll!(call.as_mut()) else {
        return Err("finish returned before the call's answer settled".into());
    };
    let envelope: Value = serde_json::from_str(&answer)?;
    assert_eq!(envelope["err"]["code"], "not_awaited");
    assert_eq!(
        reply["notAwaited"].as_array().map(Vec::len),
        Some(1),
        "the pending call is accounted for before the end"
    );
    drop(clock);
    stack.close().await?;
    Ok(())
}

#[tokio::test]
async fn dropping_the_run_cancels_its_pending_call() -> Result<(), Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let fake = FakeCdp::new();
    fake.hang("Browser.createTab");
    let stack = connect_stack(&dir, Arc::clone(&fake)).await?;
    let clock = ManualClock::pause();
    let run = stack.open_run(Duration::from_secs(10)).await?;
    let call = run.invoke("context.newPage".to_owned(), "{}", "");
    fake.received("Browser.createTab").await?;
    drop(run);
    let envelope: Value = serde_json::from_str(&call.await)?;
    assert_eq!(envelope["err"]["code"], "cancelled");
    drop(clock);
    stack.close().await?;
    Ok(())
}

/// The embedding has no host API to scrape and no startup environment to configure a push, so
/// its runs, ops and tabs report to the no-op handle, which records nothing at no cost.
#[tokio::test]
async fn the_embedding_reports_to_the_no_op_telemetry() -> Result<(), Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let stack = connect_stack(&dir, FakeCdp::new()).await?;
    let run = stack.open_run(Duration::from_secs(10)).await?;
    let reply: Value = serde_json::from_str(&run.finish().await?)?;
    assert_eq!(reply["status"], "ok", "its runs run as they always did");
    assert_eq!(
        format!("{:?}", stack.telemetry()),
        format!("{:?}", Telemetry::noop()),
        "the embedding builds no pipeline: no thread, no exporter, nothing to flush at close"
    );
    stack.close().await?;
    Ok(())
}

/// A host states the browser's launch mode: the spec runner launches BrowserOS without hosted
/// mode unless asked, and then Neo must wait for console and page errors as it does there.
#[test]
fn tests_that_hosted_mode_follows_the_hosts_launch_fact() -> Result<(), Box<dyn Error>> {
    let dir = TempDir::new()?;
    let options = |hosted_mode| HostedOptions {
        state_dir: dir.path().join("state"),
        hosted_mode,
        ..HostedOptions::default()
    };
    assert_eq!(
        options(false).config()?.env.hosted_mode,
        HostedMode::Off { value: None }
    );
    assert_eq!(options(true).config()?.env.hosted_mode, HostedMode::On);
    Ok(())
}

#[tokio::test]
async fn hosted_runs_start_unowned_and_attach_tabs_only_after_picking_a_task()
-> Result<(), Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let runtime = connect(&dir, FakeCdp::new()).await?;
    let first = runtime.open_run(Duration::from_secs(10)).await?;
    let opened: Value =
        serde_json::from_str(&first.invoke("context.newPage".to_owned(), "{}", "").await)?;
    assert_eq!(opened["pages"][0]["taskId"], Value::Null);
    let first_reply: Value = serde_json::from_str(&first.finish().await?)?;
    assert_eq!(first_reply["tasks"], json!([]));
    let second = runtime.open_run(Duration::from_secs(10)).await?;
    let init: Value = serde_json::from_str(second.init())?;
    assert_eq!(
        init["page"],
        Value::Null,
        "a new hosted run cannot inherit the first one's default"
    );
    assert_eq!(init["pages"][0]["taskId"], Value::Null);
    let picked: Value =
        serde_json::from_str(&second.invoke("neo.createTask".to_owned(), "{}", "").await)?;
    let owned: Value =
        serde_json::from_str(&second.invoke("context.newPage".to_owned(), "{}", "").await)?;
    assert_ne!(opened["ok"]["page"], owned["ok"]["page"]);
    assert_eq!(owned["pages"][0]["taskId"], picked["ok"]["id"]);
    let second_reply: Value = serde_json::from_str(&second.finish().await?)?;
    assert_eq!(second_reply["tasks"][0]["kind"], "created");
    assert_eq!(
        second_reply["tasks"][0]["tabs"][0]["tabId"],
        owned["ok"]["page"]["tab"]
    );
    finish_fixture(runtime, "task adoption fixture").await?;
    Ok(())
}

#[tokio::test]
async fn hosted_file_reads_use_default_explicit_and_empty_lists_and_protect_state()
-> Result<(), Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let fixture = dir.path().join("fixture.js");
    fs::write(&fixture, "globalThis.fixture = 1;")?;
    for (name, read_dirs, allowed) in [
        ("default", None, false),
        ("explicit", Some(vec![dir.path().to_owned()]), true),
        ("empty", Some(Vec::new()), false),
    ] {
        let fake = FakeCdp::new();
        let state = dir.path().join(name);
        let runtime = HostedRuntime::start(
            HostedOptions {
                state_dir: state.clone(),
                read_dirs,
                ..HostedOptions::default()
            },
            move |native, tabs| {
                BrowserLink::start_with(native, tabs, move || future::ready(fake.connect()))
            },
        )
        .await?;
        let run = runtime.open_run(Duration::from_secs(10)).await?;
        let answer: Value = serde_json::from_str(
            &run.invoke(
                "context.addInitScript".to_owned(),
                &json!({"path": fixture}).to_string(),
                "",
            )
            .await,
        )?;
        if allowed {
            assert!(answer.get("ok").is_some(), "{name}: {answer}");
        } else {
            assert_eq!(answer["err"]["code"], "invalid_input", "{name}: {answer}");
            assert_eq!(answer["err"]["delivery"], "not_sent");
            assert_eq!(answer["err"]["owner"], "script");
        }
        let protected = state.join("nested/new.png");
        let answer: Value = serde_json::from_str(
            &run.invoke(
                "page.saveScreenshot".to_owned(),
                &json!({"path": protected, "base64": "cGljdHVyZQ=="}).to_string(),
                "",
            )
            .await,
        )?;
        assert_eq!(answer["err"]["code"], "invalid_input", "{answer}");
        assert_eq!(answer["err"]["delivery"], "not_sent");
        assert!(!protected.exists());
        run.finish().await?;
        finish_fixture(runtime, &format!("{name} file-read fixture")).await?;
    }
    let fake = FakeCdp::new();
    let invalid = HostedRuntime::start(
        HostedOptions {
            state_dir: dir.path().join("invalid"),
            read_dirs: Some(vec!["relative".into()]),
            ..HostedOptions::default()
        },
        move |native, tabs| {
            BrowserLink::start_with(native, tabs, move || future::ready(fake.connect()))
        },
    )
    .await;
    assert!(
        invalid.is_err(),
        "hosted options use the host settings validation"
    );
    Ok(())
}

/// Starts a minimal local Jev HTTP stub that answers `neo.check` with 0.94 when authorized with
/// `accepts`, else 401. Returns its endpoint URL and the list of seen `Authorization` headers.
async fn start_jev_stub(
    accepts: &'static str,
) -> Result<(String, Arc<Mutex<Vec<String>>>), Box<dyn Error>> {
    use axum::Router;
    use axum::extract::State;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::post;
    use tokio::net::TcpListener;

    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let app = Router::new()
        .route(
            "/v1/systemone",
            post(
                move |State(seen): State<Arc<Mutex<Vec<String>>>>, headers: HeaderMap| async move {
                    let auth = headers
                        .get("authorization")
                        .and_then(|value| value.to_str().ok())
                        .unwrap_or_default()
                        .to_owned();
                    seen.lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push(auth.clone());
                    if auth != format!("Bearer {accepts}") {
                        return (
                            StatusCode::UNAUTHORIZED,
                            json!({ "detail": { "error_type": "authentication_error" } })
                                .to_string(),
                        );
                    }
                    (
                        StatusCode::OK,
                        json!({
                            "answers": {
                                "claim": { "noul": 0.94 },
                                "obstacle": { "probabilities": { "none": 1.0 } },
                            },
                            "usage": { "input_tokens": 50 },
                        })
                        .to_string(),
                    )
                },
            ),
        )
        .with_state(Arc::clone(&seen));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/v1/systemone", listener.local_addr()?);
    tokio::spawn(async move { axum::serve(listener, app).await });
    Ok((url, seen))
}

async fn connect_stack_with_env(
    dir: &TempDir,
    name: &str,
    read_dirs: Option<Vec<PathBuf>>,
    vars: &[(&str, &str)],
    fake: Arc<FakeCdp>,
) -> Result<Arc<HostedStack>, Box<dyn Error>> {
    let lookup = |key: &str| {
        vars.iter()
            .find(|(k, _)| *k == key)
            .map(|(_, value)| (*value).to_owned())
    };
    Ok(HostedStack::start_with_env(
        HostedOptions {
            state_dir: dir.path().join(name),
            read_dirs,
            execution_dir: Some(dir.path().join("profile/.browseros")),
            browseros_version: Some("0.52.1.1".to_owned()),
            hosted_mode: false,
        },
        &lookup,
        move |native, tabs| {
            BrowserLink::start_with(native, tabs, move || future::ready(fake.connect()))
        },
    )
    .await?)
}

async fn assert_hosted_jev_off(
    stack: &HostedStack,
    name: &str,
    check_input: &str,
    seen: &Arc<Mutex<Vec<String>>>,
    protected_key_file: Option<&Path>,
) -> Result<(), Box<dyn Error>> {
    let run = stack.open_run(Duration::from_secs(10)).await?;
    let answer: Value = serde_json::from_str(
        &run.invoke("neo.check".to_owned(), check_input, "run:1:1")
            .await,
    )?;
    assert_eq!(answer["err"]["owner"], "host", "{name}: {answer}");
    assert_eq!(answer["err"]["code"], "jev_unavailable", "{name}: {answer}");
    assert_eq!(answer["err"]["delivery"], "not_sent");
    assert!(
        seen.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_empty(),
        "{name}: inactive Jev must send zero HTTP requests"
    );
    if let Some(key_file) = protected_key_file {
        let read_refused: Value = serde_json::from_str(
            &run.invoke(
                "context.addInitScript".to_owned(),
                &json!({ "path": key_file }).to_string(),
                "",
            )
            .await,
        )?;
        assert_eq!(
            read_refused["err"]["code"], "invalid_input",
            "{name}: script cannot read key file while disabled: {read_refused}"
        );
        let write_refused: Value = serde_json::from_str(
            &run.invoke(
                "page.saveScreenshot".to_owned(),
                &json!({ "path": key_file, "base64": "cGljdHVyZQ==" }).to_string(),
                "",
            )
            .await,
        )?;
        assert_eq!(
            write_refused["err"]["code"], "invalid_input",
            "{name}: script cannot overwrite key file while disabled: {write_refused}"
        );
    }
    let opened: Value = serde_json::from_str(
        &run.invoke("context.newPage".to_owned(), "{}", "run:2:1")
            .await,
    )?;
    assert!(opened.get("ok").is_some(), "{name}: normal SDK works");
    run.finish().await?;
    Ok(())
}

/// Hosted startup shares the single Jev config path:
/// - disabled with a valid key present: no Jev requests, `jev_unavailable`, key file still
///   protected from scripts even with `read_dirs: ["/"]`, normal SDK usable;
/// - enabled without usable credentials: `jev_unavailable`, normal SDK usable;
/// - enabled with a stub key/endpoint: `neo.check` succeeds, 401 rotates the key file, neither
///   key leaks, and the key file stays protected from scripts.
#[tokio::test]
async fn hosted_jev_follows_flag_protects_key_file_and_rotates_on_401() -> Result<(), Box<dyn Error>>
{
    const OLD_KEY: &str = "jev-hosted-old-secret";
    const NEW_KEY: &str = "jev-hosted-new-secret";

    let dir = tempfile::tempdir()?;
    let key_file = dir.path().join("jev-key");
    fs::write(&key_file, format!("{OLD_KEY}\n"))?;
    let key_path = key_file.display().to_string();
    let missing_path = dir.path().join("missing-jev-key").display().to_string();
    let (stub_url, seen) = start_jev_stub(NEW_KEY).await?;
    let check_input = json!({
        "url": "https://shop.example/",
        "title": "Shop",
        "snapshot": "- button \"Go\" [ref=e1]",
        "claim": "the page has a Go button",
    })
    .to_string();

    for (name, flag) in [("disabled-unset", None), ("disabled-zero", Some("0"))] {
        let mut vars = vec![
            ("NEO_JEV_KEY_FILE", key_path.as_str()),
            ("NEO_JEV_URL", stub_url.as_str()),
        ];
        if let Some(flag) = flag {
            vars.push(("NEO_JEV_ENABLED", flag));
        }
        let stack =
            connect_stack_with_env(&dir, name, Some(vec!["/".into()]), &vars, FakeCdp::new())
                .await?;
        assert_hosted_jev_off(&stack, name, &check_input, &seen, Some(&key_file)).await?;
        stack.close().await?;
    }

    let missing_stack = connect_stack_with_env(
        &dir,
        "enabled-missing-key",
        Some(vec!["/".into()]),
        &[
            ("NEO_JEV_ENABLED", "1"),
            ("NEO_JEV_KEY_FILE", missing_path.as_str()),
            ("NEO_JEV_URL", stub_url.as_str()),
        ],
        FakeCdp::new(),
    )
    .await?;
    assert_hosted_jev_off(
        &missing_stack,
        "enabled-missing-key",
        &check_input,
        &seen,
        None,
    )
    .await?;
    missing_stack.close().await?;

    let active_stack = connect_stack_with_env(
        &dir,
        "enabled-stub",
        Some(vec!["/".into()]),
        &[
            ("NEO_JEV_ENABLED", "1"),
            ("NEO_JEV_KEY_FILE", key_path.as_str()),
            ("NEO_JEV_URL", stub_url.as_str()),
        ],
        FakeCdp::new(),
    )
    .await?;
    fs::write(&key_file, format!("{NEW_KEY}\n"))?;
    let run = active_stack.open_run(Duration::from_secs(10)).await?;
    let raw = run
        .invoke("neo.check".to_owned(), &check_input, "run:1:1")
        .await;
    let first: Value = serde_json::from_str(&raw)?;
    assert_eq!(first["ok"]["yes"], true, "{first}");
    assert_eq!(first["ok"]["cost"]["calls"], 2, "401 retried once");
    assert!(!raw.contains(OLD_KEY) && !raw.contains(NEW_KEY));

    let second: Value = serde_json::from_str(
        &run.invoke("neo.check".to_owned(), &check_input, "run:2:1")
            .await,
    )?;
    assert_eq!(second["ok"]["cost"]["calls"], 1, "rotated key retained");
    assert_eq!(
        *seen.lock().unwrap_or_else(PoisonError::into_inner),
        vec![
            format!("Bearer {OLD_KEY}"),
            format!("Bearer {NEW_KEY}"),
            format!("Bearer {NEW_KEY}"),
        ]
    );
    let read_refused: Value = serde_json::from_str(
        &run.invoke(
            "context.addInitScript".to_owned(),
            &json!({ "path": &key_file }).to_string(),
            "",
        )
        .await,
    )?;
    assert_eq!(
        read_refused["err"]["code"], "invalid_input",
        "key file stays protected while enabled"
    );
    run.finish().await?;
    active_stack.close().await?;
    Ok(())
}
