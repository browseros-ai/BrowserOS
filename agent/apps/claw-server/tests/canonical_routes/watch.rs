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
    reject: AtomicBool,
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
            "Browser.getProfiles" => json!({"profiles":*self.profiles.lock().await}),
            "Browser.getWindows" => json!({"windows":[window(1,"a"),window(9,"b"),window(10,"b")]}),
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

#[tokio::test]
async fn watch_only_the_exact_worker_and_window() -> anyhow::Result<()> {
    for (profile, window) in [("a", 1), ("b", 9)] {
        let app = setup(profile).await?;
        let summary = live(&app).await?;
        assert_eq!(
            summary["browserProfile"]["name"].as_str(),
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
