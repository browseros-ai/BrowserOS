use super::*;
use browseros_core::{NativeCapabilities, TargetIntent};
use std::sync::atomic::AtomicU64;
use tokio::sync::Mutex;

const LIVE: &str = "/api/v1/cockpit/live";
const WATCH: &str = "/api/v1/sessions/session-live/watch";
const ORIGIN: &[(&str, &str)] = &[("origin", BROWSERCLAW_EXTENSION_ORIGIN)];

#[derive(Default)]
pub(super) struct Browser {
    pub(super) epoch: AtomicU64,
    profiles: Mutex<Value>,
    workers: Mutex<Vec<Value>>,
    calls: Mutex<Vec<(String, Value)>>,
    attach_gate: Mutex<Option<Arc<GetTabsGate>>>,
    ack_gate: Mutex<Option<Arc<GetTabsGate>>>,
    reject: AtomicBool,
    window_reads: AtomicUsize,
    profile_reads: AtomicUsize,
    duplicate_window: AtomicBool,
}

impl Browser {
    pub(super) async fn reply(
        &self,
        method: &str,
        params: &Value,
        session: Option<&CdpSessionId>,
    ) -> Option<Value> {
        if self.profiles.lock().await.is_null() {
            return None;
        }
        let response = match method {
            "Browser.getProfiles" => {
                self.profile_reads.fetch_add(1, Ordering::SeqCst);
                json!({"profiles":*self.profiles.lock().await})
            }
            "Browser.getWindows" => {
                self.window_reads.fetch_add(1, Ordering::SeqCst);
                let mut windows = vec![window(1, "a"), window(9, "b"), window(10, "b")];
                if let Some(profiles) = self.profiles.lock().await.as_array() {
                    windows.retain(|w| {
                        profiles
                            .iter()
                            .any(|p| p["browserProfileId"] == w["browserProfileId"])
                    });
                }
                if self.duplicate_window.load(Ordering::SeqCst) {
                    windows.push(window(9, "a"));
                }
                json!({"windows": windows})
            }
            "Target.getTargets" => json!({"targetInfos":*self.workers.lock().await}),
            "Target.attachToTarget" => {
                if let Some(gate) = self.attach_gate.lock().await.take() {
                    gate.entered.notify_one();
                    gate.release.notified().await;
                }
                json!({"sessionId": format!("attached-{}", params["targetId"].as_str()?)})
            }
            "Runtime.evaluate" => {
                self.calls
                    .lock()
                    .await
                    .push((session?.as_str().to_string(), params["expression"].clone()));
                if let Some(gate) = self.ack_gate.lock().await.take() {
                    gate.entered.notify_one();
                    gate.release.notified().await;
                }
                return Some(
                    json!({"result":{"type":"boolean","value": !self.reject.load(Ordering::SeqCst)}}),
                );
            }
            "Target.detachFromTarget" | "Browser.loadProfile" => json!({}),
            _ => return None,
        };
        if matches!(
            method,
            "Target.attachToTarget" | "Target.detachFromTarget" | "Browser.loadProfile"
        ) {
            self.calls
                .lock()
                .await
                .push((method.to_string(), params.clone()));
        }
        Some(response)
    }
}

fn window(id: i64, profile: &str) -> Value {
    json!({"windowId":id,"windowType":"normal","bounds":{},"isActive":true,"isVisible":true,"tabCount":1,
        "browserProfileId":profile,"liveBrowserContextId":format!("context-{profile}")})
}

fn worker(profile: &str) -> Value {
    json!({"type":"service_worker","targetId":profile,"browserContextId":format!("context-{profile}"),
        "url":format!("{BROWSERCLAW_EXTENSION_ORIGIN}/background.js")})
}

fn intent() -> TargetIntent {
    TargetIntent {
        browser_profile_id: "b".to_string().into(),
        directory: "Profile 2".into(),
        name: "Old name".into(),
        window: None,
    }
}

async fn setup(profile: &str) -> anyhow::Result<TestApp> {
    let app = test_app().await?;
    let fixture = seed_live_fixture(&app).await?;
    app.state.ultrafast.set(true);
    if profile == "b" {
        app.state
            .targets
            .set(fixture.primary.id(), intent())
            .await?;
    }
    let browser = BrowserSession::new_with_native(
        app.connection.clone(),
        BrowserSessionHooks::default(),
        NativeCapabilities::from_browseros_version(Some("0.54.0.1")),
    );
    app.state.browser.set_session_for_testing(browser).await;
    *app.connection.watch.profiles.lock().await = json!([
        {"browserProfileId":"a","directory":"Default","name":"Renamed original","loaded":true,"browserContextId":"context-a"},
        {"browserProfileId":"b","directory":"Profile 2","name":"Team","loaded":true,"browserContextId":"context-b"}
    ]);
    *app.connection.watch.workers.lock().await = vec![worker("a"), worker("b")];
    for tab in app.connection.tabs.lock().await.iter_mut().skip(6) {
        tab["browserProfileId"] = json!(profile);
        tab["liveBrowserContextId"] = json!(format!("context-{profile}"));
        tab["windowId"] = json!(if profile == "a" { 1 } else { 9 });
        tab["url"] = json!("https://same.invalid/");
    }
    Ok(app)
}

async fn live(app: &TestApp) -> anyhow::Result<Value> {
    let (status, _, bytes) =
        request_with_headers(&app.router, "POST", LIVE, None, ORIGIN, "").await?;
    assert_eq!(status, StatusCode::OK);
    let body = json_body(&bytes)?;
    Ok(session_item(&body, "session-live")?.clone())
}

fn click(summary: &Value) -> Value {
    let tab = &summary["live"]["browserTabs"][0];
    assert_eq!(tab["browserTabId"], 101);
    assert!(tab["watchToken"].is_string());
    json!({"browserTabId":101,"watchToken":tab["watchToken"]})
}

async fn post(router: &Router, body: &Value) -> anyhow::Result<StatusCode> {
    let (status, _, bytes) = request_with_headers(
        router,
        "POST",
        WATCH,
        Some("application/json"),
        ORIGIN,
        body.to_string(),
    )
    .await?;
    let text = String::from_utf8(bytes)?;
    assert!(!text.contains("context-") && !text.contains("target-") && !text.contains("Team"));
    Ok(status)
}

async fn sole_profile(directory: &str) -> anyhow::Result<TestApp> {
    let app = setup("a").await?;
    app.state.ultrafast.set(false);
    let browser = &app.connection.watch;
    *browser.profiles.lock().await = json!([{
        "browserProfileId":"a","directory":directory,"name":"Personal",
        "loaded":true,"browserContextId":"context-a"
    }]);
    *browser.workers.lock().await = vec![worker("a")];
    Ok(app)
}

#[tokio::test]
async fn watch_sole_profile_uses_the_implicit_account_without_selecting_it() -> anyhow::Result<()> {
    let id = SessionId::new("session-live");
    for directory in ["Default", "Profile 2"] {
        let app = sole_profile(directory).await?;
        let summary = live(&app).await?;
        assert!(
            summary["live"]["browserTabs"][0]
                .get("browserProfile")
                .is_none()
        );
        assert_eq!(
            post(&app.router, &click(&summary)).await?,
            StatusCode::NO_CONTENT
        );
        assert!(app.state.targets.get(&id).await.is_none());
        let calls = app.connection.watch.calls.lock().await;
        assert_eq!(calls.len(), 3);
        assert_eq!(calls[0].1["targetId"], "a");
        assert_eq!(calls[1].0, "attached-a");
        assert!(
            calls[1]
                .1
                .as_str()
                .is_some_and(|e| e.contains("browserosWatchTab(101,1,"))
        );
        assert_eq!(calls[2].0, "Target.detachFromTarget");
    }
    Ok(())
}

#[tokio::test]
async fn watch_sole_profile_does_not_authorize_an_explicit_selection() -> anyhow::Result<()> {
    let app = sole_profile("Profile 2").await?;
    let id = SessionId::new("session-live");
    let mut explicit = intent();
    explicit.browser_profile_id = "a".to_string().into();
    app.state.targets.set(&id, explicit).await?;
    app.state.ultrafast.set(true);
    let body = click(&live(&app).await?);
    app.state.ultrafast.set(false);
    assert!(live(&app).await?["live"]["browserTabs"][0]["watchToken"].is_null());
    assert_eq!(post(&app.router, &body).await?, StatusCode::CONFLICT);
    assert!(app.state.targets.get(&id).await.is_some());
    assert!(app.connection.watch.calls.lock().await.is_empty());
    Ok(())
}

#[tokio::test]
async fn watch_sole_profile_loses_eligibility_when_a_second_profile_appears() -> anyhow::Result<()>
{
    let app = sole_profile("Profile 2").await?;
    let body = click(&live(&app).await?);
    let browser = &app.connection.watch;
    let gate = Arc::new(GetTabsGate {
        entered: Notify::new(),
        release: Notify::new(),
    });
    *browser.attach_gate.lock().await = Some(gate.clone());
    let router = app.router.clone();
    let click = body.clone();
    let task = tokio::spawn(async move { post(&router, &click).await });
    tokio::time::timeout(Duration::from_secs(2), gate.wait_until_entered()).await?;
    let only = browser.profiles.lock().await[0].clone();
    *browser.profiles.lock().await = json!([only, {
        "browserProfileId":"b","directory":"Profile 3","name":"Second","loaded":false
    }]);
    gate.release();
    assert_eq!(task.await??, StatusCode::CONFLICT);
    assert!(live(&app).await?["live"]["browserTabs"][0]["watchToken"].is_null());
    assert_eq!(post(&app.router, &body).await?, StatusCode::CONFLICT);
    let calls = browser.calls.lock().await;
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].0, "Target.attachToTarget");
    assert_eq!(calls[1].0, "Target.detachFromTarget");
    Ok(())
}

#[tokio::test]
async fn watch_only_the_exact_worker_and_window() -> anyhow::Result<()> {
    for (profile, window) in [("a", 1), ("b", 9)] {
        let app = setup(profile).await?;
        let summary = live(&app).await?;
        assert_eq!(
            summary["live"]["browserTabs"][0]["browserProfile"]["name"].as_str(),
            (profile == "b").then_some("Team")
        );
        assert_eq!(
            post(&app.router, &click(&summary)).await?,
            StatusCode::NO_CONTENT
        );
        let calls = app.connection.watch.calls.lock().await;
        assert_eq!(calls.len(), 3);
        assert_eq!(calls[0].1["targetId"], profile);
        assert_eq!(calls[1].0, format!("attached-{profile}"));
        assert!(
            calls[1]
                .1
                .as_str()
                .is_some_and(|e| e.contains(&format!("browserosWatchTab(101,{window},")))
        );
        assert_eq!(calls[2].1["sessionId"], format!("attached-{profile}"));
    }
    Ok(())
}

#[tokio::test]
async fn watch_denies_other_origins_and_keeps_metadata_private() -> anyhow::Result<()> {
    let app = setup("b").await?;
    for uri in [LIVE, WATCH] {
        for headers in [
            vec![],
            vec![("origin", "null")],
            vec![("sec-fetch-site", "none")],
            vec![("origin", "https://site.invalid")],
            vec![("origin", "chrome-extension://other")],
        ] {
            let (status, _, _) = request_with_headers(
                &app.router,
                "POST",
                uri,
                Some("application/json"),
                &headers,
                "{}",
            )
            .await?;
            assert_eq!(status, StatusCode::FORBIDDEN);
        }
    }
    let (_, _, bytes) =
        request(&app.router, "GET", "/api/v1/sessions?status=live", None, "").await?;
    let text = String::from_utf8(bytes)?;
    for field in [
        "Team",
        "browserProfile",
        "watchToken",
        "context-b",
        "target-7",
    ] {
        assert!(!text.contains(field));
    }
    let mut body = click(&live(&app).await?);
    body["windowId"] = json!(1);
    assert!(post(&app.router, &body).await?.is_client_error());
    assert!(app.connection.watch.calls.lock().await.is_empty());
    Ok(())
}

#[tokio::test]
async fn watch_never_guesses_a_worker() -> anyhow::Result<()> {
    let app = setup("b").await?;
    let body = click(&live(&app).await?);
    let mut unrelated = worker("b");
    unrelated["url"] = json!(format!(
        "{BROWSERCLAW_EXTENSION_ORIGIN}.other/background.js"
    ));
    let mut page = worker("b");
    page["type"] = json!("page");
    let mut missing = worker("b");
    missing["browserContextId"] = Value::Null;
    let mut duplicate = worker("b");
    duplicate["targetId"] = json!("second");
    for workers in [
        vec![],
        vec![worker("a"), unrelated, page, missing],
        vec![worker("b"), duplicate],
    ] {
        *app.connection.watch.workers.lock().await = workers;
        assert_eq!(post(&app.router, &body).await?, StatusCode::CONFLICT);
    }
    assert!(app.connection.watch.calls.lock().await.is_empty());
    Ok(())
}

#[tokio::test]
async fn watch_rejects_conflicting_windows_and_reselected_sdk_claims() -> anyhow::Result<()> {
    let app = setup("b").await?;
    let id = SessionId::new("session-live");
    app.state.targets.clear(&id).await?;
    let body = click(&live(&app).await?);
    let browser = &app.connection.watch;
    browser.duplicate_window.store(true, Ordering::SeqCst);
    assert_eq!(post(&app.router, &body).await?, StatusCode::CONFLICT);
    browser.duplicate_window.store(false, Ordering::SeqCst);
    app.state.targets.set(&id, intent()).await?;
    app.state.targets.clear(&id).await?;
    assert_eq!(post(&app.router, &body).await?, StatusCode::CONFLICT);
    assert!(browser.calls.lock().await.is_empty());
    Ok(())
}

#[tokio::test]
async fn watch_rejects_stale_tabs_and_claims_before_attachment() -> anyhow::Result<()> {
    let app = setup("b").await?;
    let body = click(&live(&app).await?);
    let mut other = body.clone();
    other["browserTabId"] = json!(102);
    assert_eq!(post(&app.router, &other).await?, StatusCode::CONFLICT);
    let original = app.connection.tabs.lock().await[6].clone();
    for (field, value) in [
        ("targetId", json!("replacement")),
        ("windowId", json!(10)),
        ("liveBrowserContextId", json!("off-the-record")),
        ("browserProfileId", json!("a")),
        ("windowId", Value::Null),
    ] {
        app.connection.tabs.lock().await[6][field] = value;
        assert_eq!(
            post(&app.router, &body).await?,
            StatusCode::CONFLICT,
            "{field}"
        );
        app.connection.tabs.lock().await[6] = original.clone();
    }
    for session in ["session-live-shared-profile", "session-live"] {
        app.state.session_tabs.enqueue_claim_tab_for_session(
            101,
            Some("target-7".into()),
            session.into(),
            "fixture".into(),
            200,
        );
        assert_eq!(post(&app.router, &body).await?, StatusCode::CONFLICT);
    }
    let new = click(&live(&app).await?);
    assert_ne!(new, body);
    app.connection.remove_tab(101).await;
    assert_eq!(post(&app.router, &new).await?, StatusCode::CONFLICT);
    assert!(app.connection.watch.calls.lock().await.is_empty());
    Ok(())
}

#[tokio::test]
async fn watch_respects_profile_availability_plan_and_pin() -> anyhow::Result<()> {
    let app = setup("b").await?;
    let body = click(&live(&app).await?);
    let catalog = &app.connection.watch.profiles;
    catalog.lock().await[1]["name"] = json!("Default");
    assert_eq!(
        live(&app).await?["live"]["browserTabs"][0]["browserProfile"]["name"],
        "Default"
    );
    catalog.lock().await[1]["name"] = json!("");
    assert_eq!(
        live(&app).await?["live"]["browserTabs"][0]["browserProfile"]["name"],
        ""
    );
    catalog.lock().await[1]["loaded"] = json!(false);
    assert!(live(&app).await?["live"]["browserTabs"][0]["watchToken"].is_null());
    assert_eq!(post(&app.router, &body).await?, StatusCode::CONFLICT);
    catalog.lock().await[1]["loaded"] = json!(true);
    app.state.ultrafast.set(false);
    assert!(live(&app).await?["live"]["browserTabs"][0]["watchToken"].is_null());
    assert_eq!(post(&app.router, &body).await?, StatusCode::CONFLICT);
    app.state.ultrafast.set(true);
    let mut pinned = intent();
    pinned.window = Some(browseros_core::WindowSelection::Pinned {
        window_id: browseros_core::WindowId(10),
    });
    app.state
        .targets
        .set(&SessionId::new("session-live"), pinned)
        .await?;
    let snapshot = live(&app).await?;
    assert_eq!(
        snapshot["live"]["browserTabs"][0]["browserProfile"]["name"],
        ""
    );
    assert_eq!(
        post(&app.router, &click(&snapshot)).await?,
        StatusCode::CONFLICT
    );
    assert_eq!(post(&app.router, &body).await?, StatusCode::CONFLICT);
    assert!(app.connection.watch.calls.lock().await.is_empty());
    Ok(())
}

#[tokio::test]
async fn watch_rechecks_after_attach_and_cleans_up_on_cancellation() -> anyhow::Result<()> {
    for case in [
        "worker", "rebind", "tab", "stop", "transfer", "epoch", "cancel",
    ] {
        let app = setup("b").await?;
        let body = click(&live(&app).await?);
        let browser = &app.connection.watch;
        let gate = Arc::new(GetTabsGate {
            entered: Notify::new(),
            release: Notify::new(),
        });
        *browser.attach_gate.lock().await = Some(gate.clone());
        let router = app.router.clone();
        let task = tokio::spawn(async move { post(&router, &body).await });
        tokio::time::timeout(Duration::from_secs(2), gate.wait_until_entered()).await?;
        let id = SessionId::new("session-live");
        match case {
            "worker" => browser.workers.lock().await[1]["targetId"] = json!("replacement"),
            "rebind" => {
                app.state.targets.set(&id, intent()).await?;
            }
            "tab" => app.connection.tabs.lock().await[6]["windowId"] = json!(10),
            "stop" => app
                .state
                .sessions
                .lookup(&id)
                .await
                .ok_or_else(|| anyhow::anyhow!("missing live session"))?
                .request_operator_stop(),
            "transfer" => app.state.session_tabs.enqueue_claim_tab_for_session(
                101,
                Some("target-7".into()),
                "other".into(),
                "other".into(),
                200,
            ),
            "epoch" => {
                browser.epoch.fetch_add(1, Ordering::SeqCst);
            }
            _ => {
                task.abort();
                assert!(task.await.is_err());
                gate.release();
                tokio::time::timeout(Duration::from_secs(2), async {
                    while browser.calls.lock().await.len() < 2 {
                        tokio::task::yield_now().await;
                    }
                })
                .await?;
                assert_eq!(browser.calls.lock().await[1].0, "Target.detachFromTarget");
                continue;
            }
        }
        gate.release();
        assert_eq!(task.await??, StatusCode::CONFLICT, "{case}");
        let calls = browser.calls.lock().await;
        // Disconnect already released the old session. Its ID must never
        // be used for cleanup on the replacement connection.
        if case == "epoch" {
            assert_eq!(calls.len(), 1);
        } else {
            assert_eq!(calls.len(), 2, "{case}");
            assert_eq!(calls[1].0, "Target.detachFromTarget");
        }
    }
    Ok(())
}

#[tokio::test]
async fn watch_never_retries_an_unconfirmed_focus() -> anyhow::Result<()> {
    let app = setup("a").await?;
    app.connection.watch.reject.store(true, Ordering::SeqCst);
    assert_eq!(
        post(&app.router, &click(&live(&app).await?)).await?,
        StatusCode::CONFLICT
    );
    let calls = app.connection.watch.calls.lock().await;
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[2].0, "Target.detachFromTarget");
    Ok(())
}

#[tokio::test]
async fn watch_uses_the_actual_sdk_claim_without_a_saved_classic_binding() -> anyhow::Result<()> {
    let app = setup("b").await?;
    let id = SessionId::new("session-live");
    assert!(app.state.config.serves_playwright_run());
    app.state.targets.clear(&id).await?;
    let summary = live(&app).await?;
    assert_eq!(
        summary["live"]["browserTabs"][0]["browserProfile"]["name"],
        "Team"
    );
    let body = click(&summary);
    assert_eq!(post(&app.router, &body).await?, StatusCode::NO_CONTENT);
    assert!(app.state.targets.get(&id).await.is_none());
    assert_eq!(
        app.connection.watch.calls.lock().await[0].1["targetId"],
        "b"
    );
    app.state.ultrafast.set(false);
    assert!(live(&app).await?["live"]["browserTabs"][0]["watchToken"].is_null());
    assert_eq!(post(&app.router, &body).await?, StatusCode::CONFLICT);
    Ok(())
}

#[tokio::test]
async fn watch_routes_and_labels_individual_sdk_tabs_while_waiting_for_help() -> anyhow::Result<()>
{
    let app = setup("b").await?;
    let id = SessionId::new("session-live");
    app.state.targets.clear(&id).await?;
    {
        let mut tabs = app.connection.tabs.lock().await;
        tabs[7]["browserProfileId"] = json!("a");
        tabs[7]["liveBrowserContextId"] = json!("context-a");
        tabs[7]["windowId"] = json!(1);
    }
    let summary = live(&app).await?;
    assert_eq!(
        summary["live"]["browserTabs"][0]["browserProfile"]["name"],
        "Team"
    );
    let secondary = &summary["live"]["browserTabs"][1];
    assert_eq!(secondary["browserTabId"], 102);
    let mut request = click(&summary);
    request["browserTabId"] = json!(102);
    assert_eq!(post(&app.router, &request).await?, StatusCode::CONFLICT);
    request["watchToken"] = secondary["watchToken"].clone();
    assert_eq!(post(&app.router, &request).await?, StatusCode::NO_CONTENT);
    let calls = app.connection.watch.calls.lock().await;
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[0].1["targetId"], "a");
    assert!(
        calls[1]
            .1
            .as_str()
            .is_some_and(|e| e.contains("browserosWatchTab(102,1,"))
    );
    drop(calls);
    app.state
        .help
        .open(
            &id,
            claw_server::services::help::HelpOpenParams {
                request_id: "request".into(),
                reason: "Help".into(),
                details: None,
                resume_hint: None,
                kind: None,
                browser_tab_id: Some(102),
                url: None,
                title: None,
            },
        )
        .await;
    let waiting = live(&app).await?;
    assert_eq!(waiting["live"]["helpRequest"]["browserTabId"], 102);
    assert!(waiting["browserProfile"].is_null());
    assert_eq!(
        waiting["live"]["browserTabs"][0]["browserProfile"]["name"],
        "Team"
    );
    assert!(waiting["live"]["browserTabs"][1]["browserProfile"].is_null());
    app.state.targets.set(&id, intent()).await?;
    assert_eq!(post(&app.router, &request).await?, StatusCode::CONFLICT);
    request["watchToken"] = live(&app).await?["live"]["browserTabs"][1]["watchToken"].clone();
    assert!(request["watchToken"].is_string());
    assert_eq!(post(&app.router, &request).await?, StatusCode::CONFLICT);
    assert_eq!(app.connection.watch.calls.lock().await.len(), 3);
    Ok(())
}

#[tokio::test]
async fn watch_discards_a_late_ack_after_ownership_transfer() -> anyhow::Result<()> {
    let app = setup("b").await?;
    let body = click(&live(&app).await?);
    let gate = Arc::new(GetTabsGate {
        entered: Notify::new(),
        release: Notify::new(),
    });
    *app.connection.watch.ack_gate.lock().await = Some(gate.clone());
    let router = app.router.clone();
    let task = tokio::spawn(async move { post(&router, &body).await });
    tokio::time::timeout(Duration::from_secs(2), gate.wait_until_entered()).await?;
    app.state.session_tabs.enqueue_claim_tab_for_session(
        101,
        Some("target-7".into()),
        "other".into(),
        "other".into(),
        200,
    );
    gate.release();
    assert_eq!(task.await??, StatusCode::CONFLICT);
    let calls = app.connection.watch.calls.lock().await;
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[2].0, "Target.detachFromTarget");
    Ok(())
}

#[tokio::test]
async fn cockpit_discloses_only_current_per_tab_names_without_loading_or_selecting()
-> anyhow::Result<()> {
    let app = setup("b").await?;
    app.state.ultrafast.set(false);
    let browser = &app.connection.watch;
    let summary = live(&app).await?;
    assert_eq!(browser.profile_reads.load(Ordering::SeqCst), 1);
    assert_eq!(browser.window_reads.load(Ordering::SeqCst), 0);
    assert!(summary["browserProfile"].is_null());
    for i in 0..2 {
        let tab = &summary["live"]["browserTabs"][i];
        assert_eq!(tab["browserProfile"], json!({"name":"Team"}));
        assert!(tab["watchToken"].is_null());
    }
    let text = summary.to_string();
    for private in [
        "Renamed original",
        "Profile 2",
        "browserProfileId",
        "context-b",
        "target-7",
    ] {
        assert!(!text.contains(private));
    }
    let profiles = browser.profiles.lock().await.clone();
    for unknown in [
        json!([profiles[1]]),
        json!([profiles[0], profiles[0]]),
        json!([profiles[0], profiles[1], profiles[1]]),
        json!("invalid"),
    ] {
        *browser.profiles.lock().await = unknown;
        assert!(live(&app).await?["live"]["browserTabs"][0]["browserProfile"].is_null());
    }
    *browser.profiles.lock().await = profiles;
    for (field, value) in [
        ("liveBrowserContextId", json!("private")),
        ("browserProfileId", Value::Null),
        ("targetId", json!("replacement")),
    ] {
        let original = app.connection.tabs.lock().await[6].clone();
        app.connection.tabs.lock().await[6][field] = value;
        assert!(live(&app).await?["live"]["browserTabs"][0]["browserProfile"].is_null());
        app.connection.tabs.lock().await[6] = original;
    }
    app.state
        .browser
        .set_session_for_testing(BrowserSession::new_with_native(
            app.connection.clone(),
            BrowserSessionHooks::default(),
            NativeCapabilities::from_browseros_version(Some("0.50.0.0")),
        ))
        .await;
    assert!(live(&app).await?["live"]["browserTabs"][0]["browserProfile"].is_null());
    assert_eq!(browser.window_reads.load(Ordering::SeqCst), 0);
    assert!(browser.calls.lock().await.is_empty());
    Ok(())
}
