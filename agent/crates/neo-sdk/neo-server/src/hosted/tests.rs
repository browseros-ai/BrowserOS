//! Hosted lifecycle through the production stack and the existing fake CDP seam.

use std::error::Error;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::Poll;
use std::time::Duration;
use std::{fs, future, io};

use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use browseros_cdp::CdpError;
use browseros_core::{CoreError, TabId, WithheldFeatures};
use futures_util::future::BoxFuture;
use neo_telemetry::Telemetry;
use neo_trace::{
    Delivery, OperationId, OperationKind, OperationRow, Outcome, PageState, RunId, RunStatus,
    TaskId, TraceStore,
};
use rmcp::model::JsonObject;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio::time;
use tokio_util::sync::CancellationToken;
use tokio_util::task::AbortOnDropHandle;

use super::hosted_stack::HostedStack;
use super::{
    EmbeddedEngine, EmbeddedOptions, EmbeddedReply, HostArgs, HostError, HostHandler, HostMethod,
    HostOperation, HostedOptions, HostedRuntime, RunTarget, WriteBarrier,
};
use crate::browser::BrowserLink;
use crate::config::HostedMode;
use crate::run::RUN_META_KEY;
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

async fn embed(dir: &TempDir, fake: Arc<FakeCdp>) -> Result<EmbeddedEngine, Box<dyn Error>> {
    embed_on(dir, fake, 0).await
}

async fn embed_on(
    dir: &TempDir,
    fake: Arc<FakeCdp>,
    port: u16,
) -> Result<EmbeddedEngine, Box<dyn Error>> {
    Ok(EmbeddedEngine::start_on(
        port,
        EmbeddedOptions {
            state_dir: dir.path().join("state"),
            script_cdp: true,
            settings: json!({"tabs":{"scope":"browser"},"trace":{"screenshots":"off"}}),
            ..EmbeddedOptions::default()
        },
        move |native, tabs| {
            BrowserLink::start_with(native, tabs, move || future::ready(fake.connect()))
        },
    )
    .await?)
}

async fn wait_for_browser(engine: &EmbeddedEngine) -> Result<(), Box<dyn Error>> {
    time::timeout(Duration::from_secs(10), async {
        while engine.ready().is_err() {
            time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    Ok(())
}

async fn desktop_value(engine: &EmbeddedEngine, code: &str) -> Result<Value, Box<dyn Error>> {
    let reply = engine
        .run(
            serde_json::from_value(json!({"code": code}))?,
            None,
            Value::Null,
            WithheldFeatures::none(),
        )
        .await?;
    let result = reply.structured_content.ok_or("missing script result")?;
    result
        .get("value")
        .cloned()
        .ok_or_else(|| format!("{result}").into())
}

const LIST_TABS: &str = "return context.pages().map(p => p.tabId)";

#[tokio::test]
async fn desktop_engines_leave_launch_tabs_visible_and_closed() -> Result<(), Box<dyn Error>> {
    for url in ["about:blank", "chrome://newtab/", "chrome://new-tab-page/"] {
        let fake = FakeCdp::new();
        let launch = fake.open_tab(url, "Launch");
        let other = fake.open_tab("data:text/html,fixture", "Other");
        let dirs = [tempfile::tempdir()?, tempfile::tempdir()?];
        let first = embed(&dirs[0], Arc::clone(&fake)).await?;
        let second = embed(&dirs[1], Arc::clone(&fake)).await?;
        for engine in [&first, &second] {
            wait_for_browser(engine).await?;
            assert_eq!(
                desktop_value(engine, LIST_TABS).await?,
                json!([launch, other])
            );
        }
        assert!(fake.close_tab(launch));
        for engine in [&first, &second] {
            assert_eq!(desktop_value(engine, LIST_TABS).await?, json!([other]));
        }
        fake.drop_connection();
        fake.reconnect();
        for engine in [&first, &second] {
            wait_for_browser(engine).await?;
            assert_eq!(desktop_value(engine, LIST_TABS).await?, json!([other]));
            engine.close().await?;
        }
        assert_eq!(
            fake.count("Browser.createTab"),
            0,
            "no replacement for {url}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn desktop_only_opens_an_ordinary_new_tab_before_the_final_close()
-> Result<(), Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let fake = FakeCdp::new();
    fake.open_tab("data:text/html,first", "First");
    fake.open_tab("data:text/html,second", "Second");
    let engine = embed(&dir, Arc::clone(&fake)).await?;
    wait_for_browser(&engine).await?;
    let close = "await context.pages()[0].close(); return true";
    assert_eq!(desktop_value(&engine, close).await?, true);
    assert_eq!(fake.tabs().len(), 1);
    assert_eq!(fake.count("Browser.createTab"), 0, "another page survived");
    assert_eq!(desktop_value(&engine, close).await?, true);
    assert_eq!(fake.tabs().len(), 1);
    // context.pages() is synchronous. A fresh run observes the new native tab.
    assert_eq!(desktop_value(&engine, LIST_TABS).await?, json!(fake.tabs()));
    let writes: Vec<_> = fake
        .calls()
        .into_iter()
        .filter(|call| {
            matches!(
                call.method.as_str(),
                "Browser.createTab" | "Target.closeTarget"
            )
        })
        .collect();
    assert_eq!(writes.len(), 3);
    assert_eq!(writes[0].method, "Target.closeTarget");
    assert_eq!(writes[1].method, "Browser.createTab");
    assert_eq!(
        writes[1].params,
        json!({"windowId":1,"background":true,"url":"chrome://newtab/"})
    );
    assert_eq!(writes[2].method, "Target.closeTarget");
    assert!(fake.close_tab(fake.tabs()[0]));
    assert_eq!(desktop_value(&engine, LIST_TABS).await?, json!([]));
    engine.close().await?;
    assert_eq!(fake.count("Browser.createTab"), 1);
    Ok(())
}

#[tokio::test]
async fn desktop_legacy_close_checks_directory_and_preserves_the_final_window()
-> Result<(), Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let fake = FakeCdp::new();
    fake.use_legacy_directory("Profile 1");
    fake.open_tab("about:blank", "First");
    let last = fake.open_tab("about:blank", "Second");
    let engine = embed(&dir, Arc::clone(&fake)).await?;
    wait_for_browser(&engine).await?;
    let close =
        "try { await context.pages()[0].close(); return 'closed' } catch (e) { return e.code }";
    fake.answer(
        "Browser.getWindows",
        json!({"windows":[{
            "windowId":1, "windowType":"normal", "bounds":{}, "isActive":true,
            "isVisible":true, "tabCount":2, "browserContextId":"Default"
        }]}),
    );
    assert_eq!(desktop_value(&engine, close).await?, "cdp_error");
    fake.unanswer("Browser.getWindows");
    fake.use_legacy_directory("");
    assert_eq!(desktop_value(&engine, close).await?, "cdp_error");
    assert_eq!(fake.count("Target.closeTarget"), 0);
    fake.use_legacy_directory("Profile 1");
    assert_eq!(desktop_value(&engine, close).await?, "closed");
    assert_eq!(fake.tabs(), [last]);
    assert_eq!(fake.count("Browser.createTab"), 0);
    assert_eq!(desktop_value(&engine, close).await?, "closed");
    assert_eq!(fake.tabs().len(), 1);
    assert!(!fake.tabs().contains(&last));
    let calls = fake.calls();
    let create = calls
        .iter()
        .find(|c| c.method == "Browser.createTab")
        .ok_or("missing new tab")?;
    assert_eq!(
        create.params,
        json!({"windowId":1,"background":true,"url":"chrome://newtab/"})
    );
    assert_eq!(fake.count("Browser.getProfiles"), 0);
    engine.close().await?;
    Ok(())
}

#[tokio::test]
async fn desktop_legacy_directory_change_during_creation_cancels_the_close()
-> Result<(), Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let fake = FakeCdp::new();
    fake.use_legacy_directory("Default");
    let original = fake.open_tab("about:blank", "Launch");
    let engine = embed(&dir, Arc::clone(&fake)).await?;
    wait_for_browser(&engine).await?;
    fake.hold_next("Browser.createTab");
    let close =
        "try { await context.pages()[0].close(); return 'closed' } catch (e) { return e.code }";
    let change = async {
        fake.received("Browser.createTab").await?;
        fake.use_legacy_directory("Profile 1");
        fake.release_held();
        Ok::<(), Box<dyn Error>>(())
    };
    let (result, ()) = time::timeout(Duration::from_secs(10), async {
        tokio::try_join!(desktop_value(&engine, close), change)
    })
    .await??;
    assert_eq!(result, "cdp_error");
    assert!(fake.tabs().contains(&original));
    assert_eq!(fake.count("Target.closeTarget"), 0);
    engine.close().await?;
    Ok(())
}

#[tokio::test]
async fn desktop_close_refuses_missing_inventory_create_failure_and_swapped_target()
-> Result<(), Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let fake = FakeCdp::new();
    let tab = fake.open_tab("about:blank", "Launch");
    let engine = embed(&dir, Arc::clone(&fake)).await?;
    wait_for_browser(&engine).await?;
    let close =
        "try { await context.pages()[0].close(); return 'closed' } catch (e) { return e.code }";
    for (window, profile, context) in [
        (2, "profile", "context"),
        (1, "other", "context"),
        (1, "profile", "reloaded"),
    ] {
        fake.answer(
            "Browser.getWindows",
            json!({"windows":[{
                "windowId":window, "windowType":"normal", "bounds":{}, "isActive":true,
                "isVisible":true, "tabCount":1, "browserProfileId":profile,
                "liveBrowserContextId":context
            }]}),
        );
        assert_eq!(desktop_value(&engine, close).await?, "cdp_error");
        fake.unanswer("Browser.getWindows");
    }
    assert_eq!(fake.count("Browser.createTab"), 0);
    for method in ["Browser.getWindows", "Browser.createTab"] {
        fake.answer(method, json!({}));
        assert_eq!(desktop_value(&engine, close).await?, "cdp_error");
        fake.unanswer(method);
        assert_eq!(fake.tabs(), [tab]);
    }
    fake.hold_next("Browser.createTab");
    let swap = async {
        fake.received_matching(|calls| {
            (calls
                .iter()
                .filter(|c| c.method == "Browser.createTab")
                .count()
                == 2)
                .then_some(())
        })
        .await?;
        assert!(fake.replace_target(tab));
        fake.release_held();
        Ok::<(), Box<dyn Error>>(())
    };
    let (result, ()) = time::timeout(Duration::from_secs(10), async {
        tokio::try_join!(desktop_value(&engine, close), swap)
    })
    .await??;
    assert_eq!(result, "cdp_error");
    assert_eq!(
        fake.count("Target.closeTarget"),
        0,
        "a new target was never admitted"
    );
    assert_eq!(
        fake.tabs().len(),
        2,
        "the unowned new tab might already be in use"
    );
    engine.close().await?;
    Ok(())
}

#[tokio::test]
async fn desktop_reconnect_during_creation_cannot_close_on_the_new_socket()
-> Result<(), Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let fake = FakeCdp::new();
    let original = fake.open_tab("about:blank", "Launch");
    let engine = embed(&dir, Arc::clone(&fake)).await?;
    wait_for_browser(&engine).await?;
    fake.hold_next("Browser.createTab");
    let reconnect = async {
        fake.received("Browser.createTab").await?;
        fake.drop_connection();
        fake.reconnect();
        fake.release_held();
        Ok::<_, Box<dyn Error>>(())
    };
    let close = desktop_value(&engine, "await context.pages()[0].close(); return true");
    let (result, changed) = time::timeout(Duration::from_secs(10), async {
        tokio::join!(close, reconnect)
    })
    .await?;
    changed?;
    assert!(result.is_err());
    assert_eq!(fake.count("Target.closeTarget"), 0);
    assert_eq!(fake.count("Browser.createTab"), 1);
    assert_eq!(fake.tabs().len(), 2);
    assert_eq!(fake.tabs()[0], original);
    engine.close().await?;
    Ok(())
}

#[tokio::test]
async fn desktop_engines_cannot_count_an_in_flight_close_as_a_survivor()
-> Result<(), Box<dyn Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let dirs = [tempfile::tempdir()?, tempfile::tempdir()?];
    let fake = FakeCdp::new();
    let left = fake.open_tab("about:blank", "Left");
    let right = fake.open_tab("about:blank", "Right");
    let first = embed_on(&dirs[0], Arc::clone(&fake), port).await?;
    let second = embed_on(&dirs[1], Arc::clone(&fake), port).await?;
    for engine in [&first, &second] {
        wait_for_browser(engine).await?;
    }
    let close = |tab: TabId| {
        format!(
            "try {{ await context.pages().find(p => p.tabId === {}).close(); return 'closed' }} catch (e) {{ return e.code }}",
            tab.0
        )
    };
    fake.hold_next("Target.closeTarget");
    let first_close = close(left);
    let competing = async {
        fake.received("Target.closeTarget").await?;
        let result = desktop_value(&second, &close(right)).await?;
        fake.release_held();
        Ok::<_, Box<dyn Error>>(result)
    };
    let (a, b) = time::timeout(Duration::from_secs(10), async {
        tokio::try_join!(desktop_value(&first, &first_close), competing)
    })
    .await??;
    assert_eq!(a, "closed");
    assert_eq!(b, "host_error");
    assert_eq!(fake.tabs(), [right]);
    assert_eq!(desktop_value(&second, &close(right)).await?, "closed");
    assert_eq!(fake.count("Browser.createTab"), 1);
    assert_eq!(fake.tabs().len(), 1);
    first.close().await?;
    second.close().await?;
    Ok(())
}

#[tokio::test]
async fn desktop_task_close_leaves_an_unowned_page() -> Result<(), Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let fake = FakeCdp::new();
    let engine = embed(&dir, Arc::clone(&fake)).await?;
    wait_for_browser(&engine).await?;
    let code = "const task = await neo.createTask(); await context.newPage(); await task.close(); return true";
    assert_eq!(desktop_value(&engine, code).await?, true);
    assert_eq!(fake.count("Target.closeTarget"), 1);
    assert_eq!(fake.tabs().len(), 1);
    assert_eq!(
        desktop_value(&engine, "return context.pages().map(p => p.taskId)").await?,
        json!([null])
    );
    engine.close().await?;
    Ok(())
}

#[tokio::test]
async fn desktop_unload_veto_keeps_both_pages_and_releases_close_reservation()
-> Result<(), Box<dyn Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let dir = tempfile::tempdir()?;
    let fake = FakeCdp::new();
    let original = fake.open_tab("data:text/html,form", "Form");
    let engine = embed_on(&dir, Arc::clone(&fake), listener.local_addr()?.port()).await?;
    wait_for_browser(&engine).await?;
    let ask = "await context.pages()[0].close({runBeforeUnload:true}); return true";
    assert_eq!(desktop_value(&engine, ask).await?, true);
    assert_eq!(fake.count("Page.close"), 1);
    assert_eq!(fake.count("Browser.createTab"), 1);
    let other = fake.tabs()[1];
    let close =
        "try { await context.pages()[1].close(); return 'closed' } catch(e) { return e.code }";
    assert_eq!(desktop_value(&engine, close).await?, "host_error");
    assert!(fake.page_event(
        original,
        "Page.javascriptDialogOpening",
        json!({"type":"beforeunload","message":"Leave?"})
    ));
    assert!(fake.page_event(
        original,
        "Page.javascriptDialogClosed",
        json!({"result":false})
    ));
    assert_eq!(fake.tabs(), [original, other]);
    time::timeout(Duration::from_secs(5), async {
        while desktop_value(&engine, close).await? == "host_error" {
            time::sleep(Duration::from_millis(10)).await;
        }
        Ok::<_, Box<dyn Error>>(())
    })
    .await??;
    assert_eq!(fake.tabs(), [original]);
    assert_eq!(fake.count("Browser.createTab"), 1);
    engine.close().await?;
    Ok(())
}

#[tokio::test]
async fn desktop_cancelled_creation_is_not_replayed() -> Result<(), Box<dyn Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let dir = tempfile::tempdir()?;
    let fake = FakeCdp::new();
    let tab = fake.open_tab("about:blank", "Original");
    let engine = embed_on(&dir, Arc::clone(&fake), listener.local_addr()?.port()).await?;
    wait_for_browser(&engine).await?;
    fake.hold_next("Browser.createTab");
    let close = "await context.pages()[0].close(); return true";
    time::timeout(Duration::from_secs(5), async {
        tokio::select! {
            result = desktop_value(&engine, close) => panic!("creation is still pending: {result:?}"),
            received = fake.received("Browser.createTab") => received,
        }
    }).await??;
    assert_eq!(fake.tabs().len(), 2);
    assert_eq!(fake.tabs()[0], tab);
    // The first call has been cancelled. A fresh run may see the browser's new tab
    // before the first reply arrives, but must never send another creation.
    let retry =
        "try { await context.pages()[0].close(); return 'closed' } catch(e) { return e.code }";
    time::timeout(Duration::from_secs(5), async {
        while desktop_value(&engine, retry).await? == "host_error" {
            time::sleep(Duration::from_millis(10)).await;
        }
        Ok::<_, Box<dyn Error>>(())
    })
    .await??;
    fake.release_held();
    assert_eq!(fake.count("Browser.createTab"), 1);
    assert_eq!(fake.count("Target.closeTarget"), 1);
    assert_eq!(fake.tabs().len(), 1);
    engine.close().await?;
    Ok(())
}

#[tokio::test]
async fn embedded_closes_before_the_first_connection() -> Result<(), Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let fake = FakeCdp::new();
    fake.set_reachable(false);
    let engine = embed(&dir, fake).await?;
    assert!(engine.ready().is_err());
    engine.close().await?;
    Ok(())
}

/// Native selection alone would miss a switch followed by a restore. The embedded
/// engine must never ask for activation, even while dispatching real input.
#[tokio::test]
async fn embedded_input_does_not_request_activation() -> Result<(), Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let fake = FakeCdp::new();
    let engine = embed(&dir, Arc::clone(&fake)).await?;
    wait_for_browser(&engine).await?;
    let code = "const p = await context.newPage(); await p.keyboard.press('PageDown'); return true";
    let reply = engine
        .run(
            serde_json::from_value(json!({"code": code}))?,
            None,
            Value::Null,
            WithheldFeatures::none(),
        )
        .await?;
    assert_eq!(
        reply.structured_content,
        Some(json!({"value":true})),
        "a script that failed after dispatch would not prove background input completed"
    );
    assert!(
        fake.count("Input.dispatchKeyEvent") > 0,
        "a rejected key press would make the zero-activation assertion vacuous"
    );
    for method in [
        "Browser.activateTab",
        "Browser.activateWindow",
        "Page.bringToFront",
        "Target.activateTarget",
    ] {
        assert_eq!(fake.count(method), 0, "desktop input requested {method}");
    }
    engine.close().await?;
    Ok(())
}

#[tokio::test]
async fn embedded_takeover_refuses_writes_until_the_last_holder_leaves()
-> Result<(), Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let fake = FakeCdp::new();
    let tab = fake.open_tab("https://example.test/", "owner");
    let other = fake.open_tab("https://other.test/", "agent");
    let engine = embed(&dir, fake).await?;
    wait_for_browser(&engine).await?;
    let close = async |tab: TabId| -> Result<Value, Box<dyn Error>> {
        let code = format!(
            "try {{ await context.pages().find(p => p.tabId === {}).close(); return 'closed' }} \
             catch (e) {{ return [e.owner, e.code] }}",
            tab.0
        );
        let reply = engine
            .run(
                serde_json::from_value(json!({"code":code}))?,
                None,
                Value::Null,
                WithheldFeatures::none(),
            )
            .await?;
        Ok(reply.structured_content.ok_or("missing reply")?)
    };
    let first = engine.take_over(tab);
    let second = engine.take_over(tab);
    let blocked = json!({"value":["host","owner_has_control"]});
    assert_eq!(close(tab).await?, blocked);
    drop(first);
    assert!(
        engine.owner_has_control(tab),
        "the second holder still blocks host actions"
    );
    assert!(
        !engine.owner_has_control(other),
        "the host may act on an unrelated tab"
    );
    assert_eq!(close(tab).await?, blocked);
    assert_eq!(close(other).await?, json!({"value":"closed"}));
    drop(second);
    assert!(
        !engine.owner_has_control(tab),
        "hand-back releases host actions too"
    );
    assert_eq!(close(tab).await?, json!({"value":"closed"}));
    engine.close().await?;
    Ok(())
}

#[tokio::test]
async fn embedded_discovers_offline_and_preserves_host_metadata() -> Result<(), Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let fake = FakeCdp::new();
    fake.set_reachable(false);
    let engine = embed(&dir, Arc::clone(&fake)).await?;
    let tool = engine.tool();
    assert_eq!(tool.name, "run");
    let args: JsonObject = serde_json::from_value(json!({"code":"return 42"}))?;
    let host = json!({"session":"desktop"});
    let call = || {
        engine.run(
            args.clone(),
            Some("task-1"),
            host.clone(),
            WithheldFeatures::none(),
        )
    };
    let offline = call().await?;
    assert_eq!(offline.is_error, Some(true));
    let content = offline.structured_content.ok_or("missing offline error")?;
    assert_eq!(content["error"]["code"], "browser_unavailable");
    fake.set_reachable(true);
    wait_for_browser(&engine).await?;
    assert_eq!(engine.tool(), tool);
    let reply = call().await?;
    assert_eq!(reply.structured_content, Some(json!({"value":42})));
    let meta = reply.meta.ok_or("missing metadata")?;
    let id = RunId::from_str(meta.0[RUN_META_KEY]["id"].as_str().ok_or("missing id")?)?;
    let (first, second) = tokio::join!(engine.close(), engine.close());
    first?;
    second?;
    assert!(engine.ready().is_err());
    assert!(call().await.is_err());
    let store = TraceStore::open(&dir.path().join("state/claw-sdk/trace.db")).await?;
    let record = store.run(id).await?.ok_or("missing trace")?;
    assert_eq!(
        record.summary.task_id.as_ref().map(TaskId::as_str),
        Some("task-1")
    );
    assert_eq!(record.host_data, Some(host));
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

struct HostedJevStub {
    url: String,
    hits: Arc<AtomicUsize>,
    seen_auth: Arc<Mutex<Vec<String>>>,
    task: JoinHandle<()>,
}

async fn start_hosted_jev_stub(
    key_file: PathBuf,
    stale_key: &'static str,
    fresh_key: &'static str,
) -> Result<HostedJevStub, Box<dyn Error>> {
    let hits = Arc::new(AtomicUsize::new(0));
    let seen_auth = Arc::new(Mutex::new(Vec::<String>::new()));
    let hits_for_stub = Arc::clone(&hits);
    let auth_for_stub = Arc::clone(&seen_auth);

    let router = Router::new().route(
        "/v1/systemone",
        post(move |headers: HeaderMap, Json(_body): Json<Value>| {
            let key_path = key_file.clone();
            let hits = Arc::clone(&hits_for_stub);
            let seen_auth = Arc::clone(&auth_for_stub);
            async move {
                let n = hits.fetch_add(1, Ordering::SeqCst);
                let auth = headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_owned();
                if let Ok(mut guard) = seen_auth.lock() {
                    guard.push(auth.clone());
                }
                if n == 0 && auth == format!("Bearer {stale_key}") {
                    let _ = fs::write(&key_path, format!("{fresh_key}\n"));
                    return (
                        StatusCode::UNAUTHORIZED,
                        Json(json!({ "detail": { "error_type": "invalid_key" } })),
                    );
                }
                if auth != format!("Bearer {fresh_key}") {
                    return (
                        StatusCode::UNAUTHORIZED,
                        Json(json!({ "detail": { "error_type": "invalid_key" } })),
                    );
                }
                (
                    StatusCode::OK,
                    Json(json!({
                        "answers": {
                            "pick_0": { "probabilities": { "e1": 0.96, "none": 0.04 } },
                            "obstacle": { "probabilities": { "none": 0.99 } }
                        },
                        "usage": { "input_tokens": 64 }
                    })),
                )
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/v1/systemone", listener.local_addr()?);
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    Ok(HostedJevStub {
        url,
        hits,
        seen_auth,
        task,
    })
}

#[tokio::test]
async fn hosted_composition_gates_jev_and_protects_key_file_when_off() -> Result<(), Box<dyn Error>>
{
    let dir = tempfile::tempdir()?;
    let key_file = dir.path().join("jev.key");
    fs::write(&key_file, "hosted-off-key\n")?;
    let key_str = key_file.to_string_lossy().into_owned();
    let stub = start_hosted_jev_stub(key_file.clone(), "hosted-off-key", "unused").await?;

    let fake_off = FakeCdp::new();
    let off_stack = HostedStack::start_with_env(
        HostedOptions {
            state_dir: dir.path().join("state-off"),
            read_dirs: Some(vec![dir.path().to_owned()]),
            ..HostedOptions::default()
        },
        &|name| match name {
            "NEO_JEV_KEY_FILE" => Some(key_str.clone()),
            "NEO_JEV_URL" => Some(stub.url.clone()),
            _ => None,
        },
        move |native, tabs| {
            BrowserLink::start_with(native, tabs, move || future::ready(fake_off.connect()))
        },
    )
    .await?;
    let off_run = off_stack.open_run(Duration::from_secs(10)).await?;
    let off_init: Value = serde_json::from_str(off_run.init())?;
    assert!(
        off_init.get("jev").is_none(),
        "disabled hosted init must omit jev: {off_init}"
    );
    let off_reply: Value = serde_json::from_str(
        &off_run
            .invoke(
                "neo.jevFind".to_owned(),
                &json!({
                    "page": { "url": "https://example.com/", "title": "", "snapshot": "- button \"Go\" [ref=e1]" },
                    "ask": "the Go button"
                })
                .to_string(),
                "run:1:1",
            )
            .await,
    )?;
    assert_eq!(off_reply["err"]["owner"], "host");
    assert_eq!(off_reply["err"]["code"], "jev_unavailable");
    for removed in ["neo.find", "neo.findAll", "neo.check", "neo.choose"] {
        let removed_reply: Value =
            serde_json::from_str(&off_run.invoke(removed.to_owned(), "{}", "run:1:2").await)?;
        assert_eq!(removed_reply["err"]["owner"], "script");
        assert_eq!(removed_reply["err"]["code"], "method_unavailable");
    }
    assert_eq!(
        stub.hits.load(Ordering::SeqCst),
        0,
        "disabled Jev makes no HTTP calls"
    );
    let leak_attempt: Value = serde_json::from_str(
        &off_run
            .invoke(
                "context.addInitScript".to_owned(),
                &json!({ "path": key_file }).to_string(),
                "run:2:1",
            )
            .await,
    )?;
    assert_eq!(
        leak_attempt["err"]["code"], "invalid_input",
        "key file must be blocked from script file reads even when Jev is disabled: {leak_attempt}"
    );
    off_run.finish().await?;
    off_stack.close().await?;
    stub.task.abort();
    Ok(())
}

#[tokio::test]
async fn hosted_composition_enables_jev_and_rotates_key_on_401() -> Result<(), Box<dyn Error>> {
    const STALE_KEY: &str = "hosted-stale-key-111";
    const FRESH_KEY: &str = "hosted-fresh-key-222";

    let dir = tempfile::tempdir()?;
    let key_file = dir.path().join("jev.key");
    fs::write(&key_file, format!("{STALE_KEY}\n"))?;
    let key_str = key_file.to_string_lossy().into_owned();
    let stub = start_hosted_jev_stub(key_file.clone(), STALE_KEY, FRESH_KEY).await?;

    let fake_on = FakeCdp::new();
    let on_stack = HostedStack::start_with_env(
        HostedOptions {
            state_dir: dir.path().join("state-on"),
            read_dirs: Some(vec![dir.path().to_owned()]),
            ..HostedOptions::default()
        },
        &|name| match name {
            "NEO_JEV_ENABLED" => Some("1".to_owned()),
            "NEO_JEV_KEY_FILE" => Some(key_str.clone()),
            "NEO_JEV_URL" => Some(stub.url.clone()),
            _ => None,
        },
        move |native, tabs| {
            BrowserLink::start_with(native, tabs, move || future::ready(fake_on.connect()))
        },
    )
    .await?;
    let on_run = on_stack.open_run(Duration::from_secs(10)).await?;
    let on_init: Value = serde_json::from_str(on_run.init())?;
    assert_eq!(on_init["jev"], json!(true));
    let raw_reply = on_run
        .invoke(
            "neo.jevFind".to_owned(),
            &json!({
                "page": { "url": "https://example.com/", "title": "Shop", "snapshot": "- button \"Go\" [ref=e1]" },
                "ask": "the Go button"
            })
            .to_string(),
            "run:1:1",
        )
        .await;
    assert!(!raw_reply.contains(STALE_KEY) && !raw_reply.contains(FRESH_KEY));
    let on_reply: Value = serde_json::from_str(&raw_reply)?;
    assert_eq!(on_reply["ok"]["outcome"], "found");
    assert_eq!(on_reply["ok"]["pick"]["ref"], "e1");
    for removed in ["neo.find", "neo.findAll", "neo.check", "neo.choose"] {
        let removed_reply: Value =
            serde_json::from_str(&on_run.invoke(removed.to_owned(), "{}", "run:2:1").await)?;
        assert_eq!(removed_reply["err"]["owner"], "script");
        assert_eq!(removed_reply["err"]["code"], "method_unavailable");
    }
    assert_eq!(
        stub.hits.load(Ordering::SeqCst),
        2,
        "stale key 401 -> rotate -> retry once"
    );
    assert_eq!(
        stub.seen_auth.lock().map(|g| g.clone()).unwrap_or_default(),
        vec![format!("Bearer {STALE_KEY}"), format!("Bearer {FRESH_KEY}")]
    );
    on_run.finish().await?;
    on_stack.close().await?;
    stub.task.abort();
    Ok(())
}

#[derive(Default)]
struct HostFixture {
    read_only: bool,
    barrier: Option<Arc<WriteBarrier>>,
    note: String,
    created: Mutex<Vec<Option<String>>>,
    root: &'static str,
    members: Vec<TabId>,
    entered: CancellationToken,
    release: CancellationToken,
    dropped: CancellationToken,
}

impl HostHandler for HostFixture {
    fn read_only(&self) -> bool {
        self.read_only
    }

    fn write_barrier(&self) -> Option<Arc<WriteBarrier>> {
        self.barrier.as_ref().map(Arc::clone)
    }

    fn allows_method(&self, name: &'static str) -> bool {
        self.barrier.is_none() || name == "neo.signal"
    }

    fn task_created_with_name(&self, name: Option<&str>) {
        self.created
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(name.map(str::to_owned));
    }

    fn task_family(&self) -> &str {
        self.root
    }

    fn call<'a>(
        &'a self,
        name: &'static str,
        input: Value,
        tabs: Vec<TabId>,
        operation: HostOperation<'a>,
    ) -> BoxFuture<'a, Result<Value, HostError>> {
        Box::pin(async move {
            let id = operation.id();
            let mut reservation = operation.reserve(&self.members)?;
            if name == "neo.closeWindow" {
                reservation.protect_close().await?;
            }
            match (name, input.as_str()) {
                ("neo.change" | "neo.closeWindow" | "neo.addToTabGroup", _) => {
                    if input["hold"] == true {
                        self.entered.cancel();
                        self.release.cancelled().await;
                    }
                    let (method, params) = match name {
                        "neo.closeWindow" => ("Browser.closeWindow", json!({"windowId":input})),
                        "neo.addToTabGroup" => (
                            "Browser.addTabsToGroup",
                            json!({"groupId":input, "tabIds":tabs}),
                        ),
                        _ => (
                            "Browser.updateTabGroup",
                            json!({"groupId":"fixture","title":"changed"}),
                        ),
                    };
                    reservation
                        .send(method, params)
                        .await?
                        .map_err(|error| match error {
                            CoreError::Cdp(CdpError::Transport(_)) => HostError::ambiguous(
                                format!("The browser could not confirm {name}."),
                            ),
                            other => HostError::from(other.to_string()),
                        })
                }
                ("neo.control" | "neo.batch" | "neo.append" | "neo.detach" | "neo.visit", _) => {
                    if input["hold"] == true {
                        let _drop = self.dropped.clone().drop_guard();
                        self.entered.cancel();
                        self.release.cancelled().await;
                    }
                    reservation.mark_sent()?;
                    Ok(
                        json!({ "tab":tabs.first(), "tabs": tabs, "input":input, "op":id, "caller": self.root,
                        "created": self.created.lock().unwrap_or_else(PoisonError::into_inner).len() }),
                    )
                }
                ("neo.signal", Some("readOnly")) => {
                    self.barrier.as_ref().ok_or("no barrier")?.close();
                    Ok(Value::Null)
                }
                ("neo.signal", Some("entered")) => {
                    self.entered.cancelled().await;
                    Ok(Value::Null)
                }
                ("neo.signal", Some("release")) => {
                    self.release.cancel();
                    Ok(Value::Null)
                }
                ("neo.signal", Some("note")) => Ok(json!(self.note)),
                ("neo.signal", Some("fail")) => Err("The host refused this operation.".into()),
                ("neo.signal" | "neo.pair", _) => Ok(input),
                _ => Err("unexpected method".into()),
            }
        })
    }
}

async fn callbacks(dir: &TempDir) -> Result<EmbeddedEngine, Box<dyn Error>> {
    callbacks_with(dir, FakeCdp::new(), EmbeddedOptions::default()).await
}

async fn callbacks_with(
    dir: &TempDir,
    fake: Arc<FakeCdp>,
    options: EmbeddedOptions,
) -> Result<EmbeddedEngine, Box<dyn Error>> {
    callbacks_on(dir, fake, options, 0).await
}

async fn callbacks_on(
    dir: &TempDir,
    fake: Arc<FakeCdp>,
    options: EmbeddedOptions,
    port: u16,
) -> Result<EmbeddedEngine, Box<dyn Error>> {
    let engine = EmbeddedEngine::start_on(
        port,
        EmbeddedOptions {
            state_dir: dir.path().join("state"),
            settings: json!({"tabs":{"scope":"browser"},"trace":{"screenshots":"off","values":"on"}}),
            host_methods: vec![
                HostMethod { name: "neo.control", writes: true, args: HostArgs::PageField("focus") },
                HostMethod { name: "neo.signal", writes: false, args: HostArgs::Value },
                HostMethod { name: "neo.pair", writes: false, args: HostArgs::Pair },
                HostMethod { name: "neo.batch", writes: true, args: HostArgs::PagesField("targets") },
                HostMethod { name: "neo.append", writes: true, args: HostArgs::ValuePages },
                HostMethod { name: "neo.detach", writes: true, args: HostArgs::Pages },
                HostMethod { name: "neo.closeWindow", writes: true, args: HostArgs::Value },
                HostMethod { name: "neo.addToTabGroup", writes: true, args: HostArgs::ValuePages },
                HostMethod { name: "neo.change", writes: true, args: HostArgs::Value },
                HostMethod { name: "neo.visit", writes: true, args: HostArgs::Page },
            ],
            ..options
        },
        move |native, tabs| {
            BrowserLink::start_with(native, tabs, move || future::ready(fake.connect()))
        },
    ).await?;
    wait_for_browser(&engine).await?;
    Ok(engine)
}

async fn script(
    engine: &EmbeddedEngine,
    task: &str,
    host: Arc<HostFixture>,
    code: &str,
) -> Result<Value, Box<dyn Error>> {
    let result = engine
        .run_with_host(
            serde_json::from_value(json!({"code":code, "timeout":10000}))?,
            Some(task),
            Value::Null,
            WithheldFeatures::none(),
            host,
        )
        .await?;
    let reply = result.structured_content.ok_or("no reply")?;
    assert!(reply.get("value").is_some(), "{reply}");
    Ok(reply["value"].clone())
}

#[tokio::test]
async fn private_host_return_stays_live_through_later_calls_and_errors()
-> Result<(), Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let engine = callbacks_with(
        &dir,
        FakeCdp::new(),
        EmbeddedOptions {
            metadata_only: true,
            ..EmbeddedOptions::default()
        },
    )
    .await?;
    let host = Arc::new(HostFixture {
        root: "test",
        note: format!("fixture-{}", RunId::new()),
        ..HostFixture::default()
    });
    for end in ["return note", "throw new Error(note)"] {
        let code = format!(
            r"
            const note = await neo.signal('note')
            console.log(note)
            try {{ await __neo.invoke(note, {{note}}) }} catch {{}}
            const echoed = await neo.signal(note)
            const pair = await neo.pair(42, {{ note: echoed }})
            if (echoed !== note || pair[1].note !== note) throw new Error('lost reply')
            {end}
        "
        );
        let reply = engine
            .run_with_host(
                serde_json::from_value(json!({"code":code}))?,
                Some("test"),
                Value::Null,
                WithheldFeatures::none(),
                Arc::<HostFixture>::clone(&host),
            )
            .await?;
        assert_eq!(reply.is_error.unwrap_or(false), end.starts_with("throw"));
        assert!(
            reply
                .structured_content
                .is_some_and(|v| v.to_string().contains(&host.note))
        );
        let meta = reply.meta.ok_or("missing run metadata")?;
        let id = RunId::from_str(meta.0[RUN_META_KEY]["id"].as_str().ok_or("missing id")?)?;
        let rows = engine.operations(id).await?;
        assert!(rows.iter().any(|row| row.name == "neo.signal"));
        assert!(rows.iter().any(|row| row.name == "neo.pair"));
    }
    // operations flushes each run. SQLite can remove the WAL as soon as the engine closes.
    let path = dir.path().join("state/claw-sdk");
    let wal = fs::read(path.join("trace.db-wal"))?;
    assert!(!wal.is_empty());
    engine.close().await?;
    for bytes in [wal, fs::read(path.join("trace.db"))?] {
        assert!(
            !bytes
                .windows(host.note.len())
                .any(|part| part == host.note.as_bytes())
        );
    }
    Ok(())
}

#[tokio::test]
async fn task_callbacks_keep_hosts_without_name_support() -> Result<(), Box<dyn Error>> {
    struct LegacyHost(AtomicUsize);

    impl HostHandler for LegacyHost {
        fn task_family(&self) -> &'static str {
            "test"
        }

        fn task_created(&self) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }

        fn call<'a>(
            &'a self,
            _: &'static str,
            _: Value,
            _: Vec<TabId>,
            _: HostOperation<'a>,
        ) -> BoxFuture<'a, Result<Value, HostError>> {
            Box::pin(async { Err("unexpected host call".into()) })
        }
    }

    let dir = tempfile::tempdir()?;
    let engine = callbacks(&dir).await?;
    let host = Arc::new(LegacyHost(AtomicUsize::new(0)));
    engine
        .run_with_host(
            serde_json::from_value(
                json!({"code":"await neo.createTask('named'); await neo.createTask()"}),
            )?,
            Some("test"),
            Value::Null,
            WithheldFeatures::none(),
            Arc::<LegacyHost>::clone(&host),
        )
        .await?;
    assert_eq!(host.0.load(Ordering::Relaxed), 2);
    engine.close().await?;
    Ok(())
}

#[tokio::test]
async fn task_callbacks_report_trimmed_names_only_on_creation() -> Result<(), Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let engine = callbacks(&dir).await?;
    let host = Arc::new(HostFixture {
        root: "test",
        ..HostFixture::default()
    });
    script(
        &engine,
        "test",
        Arc::clone(&host),
        r"
        const task = await neo.createTask('  Price Check!  ')
        await neo.createTask()
        await neo.createTask('   ')
        await neo.task(task.id)
        return true
    ",
    )
    .await?;
    assert_eq!(
        *host.created.lock().unwrap_or_else(PoisonError::into_inner),
        [Some("Price Check!".to_owned()), None, None],
        "fetching a task must not replay its creation"
    );
    engine.close().await?;
    Ok(())
}

#[tokio::test]
async fn embedded_calls_use_real_pages_and_the_hosts_task_family() -> Result<(), Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let engine = callbacks(&dir).await?;
    let ordinary = engine
        .run(
            serde_json::from_value(json!({"code":"return typeof neo.control"}))?,
            Some("alice"),
            Value::Null,
            WithheldFeatures::none(),
        )
        .await?;
    assert_eq!(
        ordinary.structured_content,
        Some(json!({"value": "undefined"}))
    );
    let alice = Arc::new(HostFixture {
        root: "alice",
        ..HostFixture::default()
    });
    let bob = Arc::new(HostFixture {
        root: "bob",
        ..HostFixture::default()
    });
    let first = script(
        &engine,
        "alice",
        Arc::clone(&alice),
        r"
        return await neo.control({ focus: page, session: 'bob', secret: 'abc' })
    ",
    )
    .await?;
    assert_eq!(first["caller"], "alice");
    assert_eq!(first["created"], 0);
    assert_eq!(first["input"], json!({"session":"bob","secret":"abc"}));
    assert!(first["tab"].is_number());
    let op = serde_json::from_value::<OperationId>(first["op"].clone())?;
    let rows = engine.operations(op.run).await?;
    let row = rows
        .iter()
        .find(|row| row.id == op)
        .ok_or("missing callback trace")?;
    assert_eq!(row.name, "neo.control");
    assert_eq!(row.kind, OperationKind::HostCall);
    assert_eq!(json!(row.tab), first["tab"]);
    assert_eq!(row.delivery, Some(Delivery::Done));
    let foreign = script(
        &engine,
        "alice",
        bob,
        r"
        try { await neo.control({focus: page}) } catch (e) { return [e.code, e.delivery] }
    ",
    )
    .await?;
    assert_eq!(foreign, json!(["page_not_in_task", "not_sent"]));
    let result = script(
        &engine,
        "alice",
        alice,
        r"
        const child = await neo.createTask('child')
        const tab = await child.newPage()
        const { caller, created } = await neo.control({focus: tab})
        const results = [caller, created, await neo.signal(), await neo.signal('ok')]
        try { await neo.signal('fail') } catch (e) { results.push(e.name, e.owner, e.message) }
        try { await neo.control({focus: page.tabId}) } catch (e) { results.push(e.code) }
        return results
    ",
    )
    .await?;
    assert_eq!(
        result,
        json!([
            "alice",
            1,
            null,
            "ok",
            "NeoError",
            "host",
            "The host refused this operation.",
            "invalid_input"
        ])
    );
    engine.close().await?;
    let store = TraceStore::open(&dir.path().join("state/claw-sdk/trace.db")).await?;
    let row = store
        .operation(op)
        .await?
        .ok_or("missing stored callback")?;
    assert_eq!(row.page.url, None);
    assert_eq!(row.page.title, None);
    assert!(row.args.is_none_or(|args| args.is_null()));
    assert_eq!(row.result, None);
    Ok(())
}

#[tokio::test]
async fn embedded_host_write_excludes_actions_until_return_or_cancellation()
-> Result<(), Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let engine = callbacks(&dir).await?;
    let fixture = || {
        Arc::new(HostFixture {
            root: "test",
            ..HostFixture::default()
        })
    };
    let results = script(&engine, "test", fixture(), r"
        const hold = neo.control({focus: page, hold: true})
        await neo.signal('entered')
        const errors = []
        for (const action of [() => page.title(), () => page.close(), () => neo.control({focus: page})]) {
            try { await action() } catch (e) { errors.push([e.code, e.delivery]) }
        }
        await neo.signal('release')
        await hold
        await neo.control({focus: page})
        return errors
    ").await?;
    assert_eq!(
        results,
        json!([
            ["page_busy", "not_sent"],
            ["page_busy", "not_sent"],
            ["page_busy", "not_sent"]
        ])
    );
    let host = fixture();
    {
        let pending = script(
            &engine,
            "test",
            Arc::clone(&host),
            "return await neo.control({focus:page, hold:true})",
        );
        tokio::select! {
            () = host.entered.cancelled() => {}
            result = pending => return Err(format!("host never entered: {result:?}").into()),
        }
    }
    time::timeout(Duration::from_secs(3), host.dropped.cancelled()).await?;
    let result = script(
        &engine,
        "test",
        fixture(),
        "return (await neo.control({focus:page})).caller",
    )
    .await?;
    assert_eq!(result, "test");
    engine.close().await?;
    Ok(())
}

#[tokio::test]
async fn embedded_arguments_preserve_order_and_reserve_every_page() -> Result<(), Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let engine = callbacks(&dir).await?;
    let host = Arc::new(HostFixture {
        root: "alice",
        ..HostFixture::default()
    });
    let results = script(
        &engine,
        "alice",
        host,
        r"
        const task = await neo.createTask('child')
        const original = await task.newPage()
        const batch = await neo.batch({ targets: [original, page], label: 'one' })
        const a = await task.newPage()
        const b = await task.newPage()
        const hold = neo.batch({ targets: [a, b], hold: true })
        await neo.signal('entered')
        const errors = []
        for (const item of [a, b]) {
            try { await neo.visit(item) } catch (e) { errors.push([e.code, e.delivery]) }
        }
        await neo.signal('release')
        await hold
        for (const list of [[], [a, b.tabId], [a, {tabId: b.tabId}]]) {
            try { await neo.detach(list) } catch (e) { errors.push(e.code) }
        }
        const appended = await neo.append('group', [b, a])
        return [
            batch.input, batch.tabs[0] === original.tabId, batch.tabs[1] === page.tabId,
            appended.input, appended.tabs[0] === b.tabId, appended.tabs[1] === a.tabId,
            (await neo.detach([a, b])).input, (await neo.visit(b)).tab === b.tabId,
            await neo.pair(42, { color: 'blue' }), errors,
        ]
    ",
    )
    .await?;
    assert_eq!(
        results,
        json!([
            {"label":"one"}, true, true, "group", true, true, null, true, [42, {"color":"blue"}],
            [["page_busy","not_sent"], ["page_busy","not_sent"], "invalid_input","invalid_input","invalid_input"]
        ])
    );
    engine.close().await?;
    Ok(())
}

#[tokio::test]
async fn embedded_batch_refuses_a_foreign_or_locked_second_page() -> Result<(), Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let engine = callbacks(&dir).await?;
    let host = |root| {
        Arc::new(HostFixture {
            root,
            ..HostFixture::default()
        })
    };
    let id = script(
        &engine,
        "alice",
        host("alice"),
        "return (await neo.visit(page)).tab",
    )
    .await?;
    let code = format!(
        r"
        const other = context.pages().find(p => p.tabId === {id})
        const own = await context.newPage()
        try {{ await neo.append('group', [own, other]) }}
        catch (e) {{ return [e.code, e.delivery, (await neo.visit(own)).tab === own.tabId] }}
    "
    );
    assert_eq!(
        script(&engine, "bob", host("bob"), &code).await?,
        json!(["page_not_in_task", "not_sent", true])
    );
    let lock = engine.take_over(serde_json::from_value(id)?);
    assert_eq!(
        script(&engine, "alice", host("alice"), &code).await?,
        json!(["owner_has_control", "not_sent", true])
    );
    drop(lock);
    engine.close().await?;
    Ok(())
}

#[tokio::test]
async fn embedded_indirect_members_are_reserved_and_rechecked_at_send() -> Result<(), Box<dyn Error>>
{
    let dir = tempfile::tempdir()?;
    let fake = FakeCdp::new();
    let engine = callbacks_with(&dir, Arc::clone(&fake), EmbeddedOptions::default()).await?;
    let host = |root, members| {
        Arc::new(HostFixture {
            root,
            members,
            ..HostFixture::default()
        })
    };
    let ids: [TabId; 2] = serde_json::from_value(
        script(
            &engine,
            "alice",
            host("alice", vec![]),
            "return [(await context.newPage()).tabId, (await context.newPage()).tabId]",
        )
        .await?,
    )?;
    let other = serde_json::from_value(
        script(
            &engine,
            "bob",
            host("bob", vec![]),
            "return (await context.newPage()).tabId",
        )
        .await?,
    )?;
    let attempt = r"
        try { return await neo.change({hold:true}) }
        catch (e) { return [e.code, e.delivery] }
    ";
    let mixed = host("alice", vec![ids[0], other]);
    assert_eq!(
        script(&engine, "alice", mixed, attempt).await?,
        json!(["page_not_in_task", "not_sent"])
    );

    let own = host("alice", ids.to_vec());
    let pending = script(&engine, "alice", Arc::clone(&own), attempt);
    tokio::pin!(pending);
    tokio::select! {
        () = own.entered.cancelled() => {}
        result = &mut pending => return Err(format!("host never reserved: {result:?}").into()),
    }
    let lock = engine.take_over(ids[1]);
    own.release.cancel();
    assert_eq!(pending.await?, json!(["owner_has_control", "not_sent"]));
    assert_eq!(
        script(&engine, "alice", Arc::clone(&own), attempt).await?,
        json!(["owner_has_control", "not_sent"])
    );
    let command = "Browser.updateTabGroup";
    assert_eq!(fake.count(command), 0);
    drop(lock);
    fake.answer(command, json!({"changed":true}));
    assert_eq!(
        script(&engine, "alice", own, "return await neo.change()").await?,
        json!({"changed":true})
    );
    assert_eq!(fake.count(command), 1);
    engine.close().await?;
    Ok(())
}

#[tokio::test]
async fn embedded_lost_replies_report_unknown_delivery() -> Result<(), Box<dyn Error>> {
    struct Case {
        error: CdpError,
        owner: &'static str,
        code: &'static str,
    }
    let command = "Browser.updateTabGroup";
    for case in [
        Case {
            error: CdpError::Timeout {
                method: command.to_owned(),
            },
            owner: "neo",
            code: "cdp_timeout",
        },
        Case {
            error: CdpError::ConnectionLost,
            owner: "neo",
            code: "browser_disconnected",
        },
        Case {
            error: CdpError::Transport(command.to_owned()),
            owner: "host",
            code: "host_error",
        },
    ] {
        let dir = tempfile::tempdir()?;
        let fake = FakeCdp::new();
        fake.fail(command, case.error);
        let engine = callbacks_with(&dir, Arc::clone(&fake), EmbeddedOptions::default()).await?;
        let host = Arc::new(HostFixture {
            root: "alice",
            ..HostFixture::default()
        });
        let result = script(
            &engine,
            "alice",
            host,
            r"
            try { await neo.change() }
            catch ({ owner, code, delivery, retryable, message }) {
                return { owner, code, delivery, retryable, leakedCommand: message.includes('Browser.') }
            }
            ",
        )
        .await?;
        assert_eq!(
            result,
            json!({
                "owner": case.owner,
                "code": case.code,
                "delivery": "unknown",
                "retryable": false,
                "leakedCommand": false,
            }),
            "the layer reporting the lost reply owns the error and the write may have landed"
        );
        assert_eq!(
            fake.count(command),
            1,
            "a lost reply must not repeat a write"
        );
        engine.close().await?;
    }
    Ok(())
}

#[tokio::test]
async fn embedded_window_and_destination_changes_respect_the_second_members_lock()
-> Result<(), Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let fake = FakeCdp::new();
    let engine = callbacks_with(&dir, Arc::clone(&fake), EmbeddedOptions::default()).await?;
    let root = "alice";
    let ids: [TabId; 2] = serde_json::from_value(
        script(
            &engine,
            root,
            Arc::new(HostFixture {
                root,
                ..HostFixture::default()
            }),
            "return [(await context.newPage()).tabId, (await context.newPage()).tabId]",
        )
        .await?,
    )?;
    let host = Arc::new(HostFixture {
        root,
        members: ids.to_vec(),
        ..HostFixture::default()
    });
    let lock = engine.take_over(ids[1]);
    let writes = r"
        const source = await context.newPage()
        const results = []
        for (const write of [
          () => neo.closeWindow(1),
          () => neo.addToTabGroup('fixture', [source]),
        ]) {
            try { results.push(await write()) }
            catch (e) { results.push([e.code, e.delivery]) }
        }
        return results
    ";
    let commands = ["Browser.closeWindow", "Browser.addTabsToGroup"];
    for command in commands {
        fake.answer(command, json!({"changed":true}));
    }
    assert_eq!(
        script(&engine, root, Arc::clone(&host), writes).await?,
        json!([
            ["owner_has_control", "not_sent"],
            ["owner_has_control", "not_sent"]
        ])
    );
    for command in commands {
        assert_eq!(fake.count(command), 0);
    }
    drop(lock);
    assert_eq!(
        script(&engine, root, host, writes).await?,
        json!([{"changed":true}, {"changed":true}])
    );
    for command in commands {
        assert_eq!(fake.count(command), 1);
    }
    engine.close().await?;
    Ok(())
}

#[tokio::test]
async fn embedded_barrier_blocks_writes_before_resolution_in_this_run_only()
-> Result<(), Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let engine = callbacks(&dir).await?;
    let barrier = Arc::<WriteBarrier>::default();
    let host = Arc::new(HostFixture {
        root: "test",
        barrier: Some(Arc::clone(&barrier)),
        ..HostFixture::default()
    });
    let result = script(
        &engine,
        "test",
        host,
        r"
        const prior = await context.newPage()
        await neo.signal('readOnly')
        const errors = []
        for (const act of [() => prior.locator('missing').click(), () => context.newPage(),
                () => prior.goto('https://fixture.invalid/'), () => prior.close(),
                () => prior.evaluate(() => 1)]) {
            try { await act() } catch (e) { errors.push([e.code, e.delivery]) }
        }
        return [typeof neo.control, errors]
    ",
    )
    .await?;
    assert_eq!(
        barrier.refused(),
        Some("locator.click"),
        "later writes must not replace the first refused commit attempt"
    );
    assert_eq!(
        result,
        json!(["undefined", vec![json!(["read_only_run", "not_sent"]); 5]]),
        "nested calls hide other host methods and refuse every write before resolving even a missing target"
    );
    let fresh = Arc::new(HostFixture {
        root: "test",
        ..HostFixture::default()
    });
    assert_eq!(
        script(
            &engine,
            "test",
            fresh,
            "await context.newPage(); return true"
        )
        .await?,
        true,
        "a new run in the same task must not inherit the closed barrier"
    );
    engine.close().await?;
    Ok(())
}

#[tokio::test]
async fn desktop_bulk_veto_releases_the_second_client_only_after_every_member_settles()
-> Result<(), Box<dyn Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let dirs = [tempfile::tempdir()?, tempfile::tempdir()?];
    let fake = FakeCdp::new();
    let other = fake.open_tab("about:blank", "Other");
    let first = callbacks_on(
        &dirs[0],
        Arc::clone(&fake),
        EmbeddedOptions::default(),
        port,
    )
    .await?;
    let second = embed_on(&dirs[1], Arc::clone(&fake), port).await?;
    wait_for_browser(&second).await?;
    let root = "alice";
    let host = |members| {
        Arc::new(HostFixture {
            root,
            members,
            ..HostFixture::default()
        })
    };
    let ids: [TabId; 2] = serde_json::from_value(
        script(
            &first,
            root,
            host(vec![]),
            "return [(await context.newPage()).tabId, (await context.newPage()).tabId]",
        )
        .await?,
    )?;
    fake.answer("Browser.closeWindow", json!({}));
    let close = format!(
        "try {{ await context.pages().find(p=>p.tabId==={}).close(); return 'closed' }} catch(e) {{ return e.code }}",
        other.0
    );
    assert_eq!(
        script(
            &first,
            root,
            host(ids.to_vec()),
            "await neo.closeWindow(1); return true"
        )
        .await?,
        true
    );
    assert_eq!(desktop_value(&second, &close).await?, "host_error");
    assert!(fake.page_event(
        ids[0],
        "Page.javascriptDialogOpening",
        json!({"type":"beforeunload","message":"Leave?"})
    ));
    assert!(fake.page_event(
        ids[0],
        "Page.javascriptDialogClosed",
        json!({"result":false})
    ));
    assert_eq!(
        desktop_value(&second, &close).await?,
        "host_error",
        "the other member is still pending"
    );
    assert!(fake.close_tab(ids[1]));
    let result = time::timeout(Duration::from_secs(4), async {
        loop {
            let result = desktop_value(&second, &close).await?;
            if result != "host_error" {
                return Ok::<_, Box<dyn Error>>(result);
            }
            time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await??;
    assert_eq!(result, "closed");
    assert_eq!(fake.tabs(), [ids[0]]);
    first.close().await?;
    second.close().await?;
    Ok(())
}

struct ServedPage {
    url: &'static str,
    title: &'static str,
}

/// Emits commit and load events on `tab` for each subsequent `Page.navigate` call observed on
/// `fake`, so `page.goto` settles against `FakeCdp::serve`.
fn spawn_navigation_responder(fake: Arc<FakeCdp>, tab: TabId) -> AbortOnDropHandle<()> {
    let target = format!("target-{}", tab.0);
    let mut seen = fake.calls().len();
    AbortOnDropHandle::new(tokio::spawn(async move {
        while let Ok((next_seen, url)) = fake
            .received_matching(|calls| {
                let slice = calls.get(seen..)?;
                slice.iter().enumerate().find_map(|(offset, call)| {
                    (call.method == "Page.navigate").then(|| {
                        let url = call
                            .params
                            .get("url")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned();
                        (seen + offset + 1, url)
                    })
                })
            })
            .await
        {
            seen = next_seen;
            let loader = format!("loader-{seen}");
            let _ = fake.page_event(
                tab,
                "Page.frameNavigated",
                json!({ "frame": { "id": target, "url": url, "loaderId": loader } }),
            );
            let _ = fake.page_event(
                tab,
                "Page.lifecycleEvent",
                json!({ "frameId": target, "loaderId": loader, "name": "load" }),
            );
        }
    }))
}

fn assert_metadata_only_page_states(
    reply: &EmbeddedReply,
    rows: &[OperationRow],
    tab: TabId,
    catalog: &ServedPage,
    search: &ServedPage,
    secret: &ServedPage,
) -> Result<(), Box<dyn Error>> {
    let debug = format!("{reply:?}");
    for forbidden in [
        catalog.url,
        catalog.title,
        search.url,
        search.title,
        secret.url,
        secret.title,
    ] {
        assert!(
            !debug.contains(forbidden),
            "Debug output must not leak {forbidden}: {debug}"
        );
    }
    let gotos: Vec<_> = rows.iter().filter(|row| row.name == "page.goto").collect();
    assert_eq!(
        gotos.len(),
        4,
        "expected two retained, one failed, and one withheld page.goto"
    );
    assert_eq!(
        reply.page_states.get(&gotos[0].id),
        Some(&PageState {
            tab_id: Some(tab),
            url: Some(catalog.url.to_owned()),
            title: Some(catalog.title.to_owned()),
        }),
        "intermediate navigation retains its own URL and title"
    );
    assert_eq!(
        reply.page_states.get(&gotos[1].id),
        Some(&PageState {
            tab_id: Some(tab),
            url: Some(search.url.to_owned()),
            title: Some(search.title.to_owned()),
        }),
        "subsequent navigation retains its own URL and title"
    );
    assert_eq!(gotos[2].outcome, Some(Outcome::Error));
    assert!(
        !reply.page_states.contains_key(&gotos[2].id),
        "failed navigation must not retain page metadata"
    );
    assert_eq!(gotos[3].outcome, Some(Outcome::Ok));
    assert!(
        !reply.page_states.contains_key(&gotos[3].id),
        "navigation after replay-protected input must be withheld even with screenshots off"
    );
    for name in ["neo.signal", "neo.visit", "keyboard.press"] {
        let op = rows
            .iter()
            .find(|row| row.name == name)
            .ok_or_else(|| format!("missing {name} row"))?;
        assert_eq!(op.outcome, Some(Outcome::Ok), "{name} should succeed");
        assert!(
            !reply.page_states.contains_key(&op.id),
            "{name} must not retain page metadata"
        );
    }
    assert!(
        reply.page_states.values().all(|page| {
            !page
                .url
                .as_deref()
                .is_some_and(|url| url.contains("/secret"))
                && !page
                    .title
                    .as_deref()
                    .is_some_and(|title| title.contains(secret.title))
        }),
        "withheld tab metadata must never appear on any op: {:?}",
        reply.page_states
    );
    for row in rows {
        assert_eq!(
            row.page.url, None,
            "stored row URL must stay None in metadata-only mode: {}",
            row.name
        );
        assert_eq!(
            row.page.title, None,
            "stored row title must stay None in metadata-only mode: {}",
            row.name
        );
    }
    Ok(())
}

fn assert_trace_files_omit(wal: &[u8], db: &[u8], needles: &[&str]) {
    for (label, bytes) in [("trace.db-wal", wal), ("trace.db", db)] {
        for needle in needles {
            assert!(
                !bytes
                    .windows(needle.len())
                    .any(|part| part == needle.as_bytes()),
                "{label} leaked {needle:?}"
            );
        }
    }
}

/// Opens a page in task `"test"` and seeds `Page.getFrameTree` / `Target.getTargets` so
/// `page.goto` can settle on `fake`.
async fn prepare_navigable_tab(
    engine: &EmbeddedEngine,
    fake: &FakeCdp,
    host: Arc<HostFixture>,
) -> Result<TabId, Box<dyn Error>> {
    let tab: TabId = serde_json::from_value(
        script(
            engine,
            "test",
            host,
            "return (await context.newPage()).tabId",
        )
        .await?,
    )?;
    fake.answer(
        "Page.getFrameTree",
        json!({ "frameTree": { "frame": {
            "id": format!("target-{}", tab.0),
            "url": "about:blank",
            "loaderId": "initial",
        } } }),
    );
    fake.answer("Target.getTargets", json!({ "targetInfos": [] }));
    Ok(tab)
}

#[tokio::test]
async fn embedded_metadata_only_retains_page_states_and_withholds_sensitive_ops()
-> Result<(), Box<dyn Error>> {
    let catalog = ServedPage {
        url: "http://127.0.0.1:4123/catalog",
        title: "Synthetic Library Catalog",
    };
    let search = ServedPage {
        url: "http://127.0.0.1:4123/catalog/search?q=Navigation",
        title: "Search Results: Navigation",
    };
    let secret = ServedPage {
        url: "http://127.0.0.1:4123/secret?q=Sensitive",
        title: "Secret Echo",
    };

    let dir = tempfile::tempdir()?;
    let fake = FakeCdp::new();
    for page in [&catalog, &search, &secret] {
        fake.serve(page.url, page.title);
    }
    let engine = callbacks_with(
        &dir,
        Arc::clone(&fake),
        EmbeddedOptions {
            metadata_only: true,
            ..EmbeddedOptions::default()
        },
    )
    .await?;
    let host = Arc::new(HostFixture {
        root: "test",
        ..HostFixture::default()
    });
    let tab = prepare_navigable_tab(&engine, &fake, Arc::clone(&host)).await?;
    let tab_id = tab.0;
    let responder = spawn_navigation_responder(Arc::clone(&fake), tab);
    let catalog_url = catalog.url;
    let search_url = search.url;
    let secret_url = secret.url;
    let code = format!(
        r"
        const target = context.pages().find(p => p.tabId === {tab_id})
        if (!target) throw new Error('missing target page')
        await target.goto('{catalog_url}')
        await target.goto('{search_url}')
        await neo.signal('ok')
        await neo.visit(target)
        try {{ await target.goto('file:///etc/passwd') }} catch {{}}
        await target.keyboard.press('a')
        await target.goto('{secret_url}')
        return 'done'
    "
    );
    let handler: Arc<dyn HostHandler> = host;
    let reply = engine
        .run_with_outputs(
            serde_json::from_value(json!({ "code": code, "timeout": 10000 }))?,
            Some("test"),
            Value::Null,
            WithheldFeatures::none(),
            RunTarget::Unbound,
            Some(handler),
        )
        .await?;
    drop(responder);
    assert!(
        !reply.result.is_error.unwrap_or(false),
        "script failed: {:?}",
        reply.result
    );
    assert_eq!(
        reply.result.structured_content,
        Some(json!({"value": "done"}))
    );
    let meta = reply.result.meta.as_ref().ok_or("missing run metadata")?;
    let id = RunId::from_str(meta.0[RUN_META_KEY]["id"].as_str().ok_or("missing id")?)?;
    let rows = engine.operations(id).await?;
    assert_metadata_only_page_states(&reply, &rows, tab, &catalog, &search, &secret)?;

    // operations flushes the run; SQLite can remove the WAL as soon as the engine closes.
    let path = dir.path().join("state/claw-sdk");
    let wal = fs::read(path.join("trace.db-wal"))?;
    assert!(!wal.is_empty(), "expected non-empty trace WAL before close");
    engine.close().await?;
    let db = fs::read(path.join("trace.db"))?;
    assert_trace_files_omit(
        &wal,
        &db,
        &[
            "/catalog",
            catalog.title,
            "Navigation",
            "/secret",
            secret.title,
        ],
    );
    Ok(())
}

mod read_only;
