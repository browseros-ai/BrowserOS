//! Exercise desktop discovery and stale profile tool calls through a disposable HTTP peer.

use browseros_cdp::{CdpError, CdpEvent, TargetedEvents};
use browseros_core::{
    BrowserSession, BrowserSessionHooks, CdpConnection, NativeCapabilities, SessionId,
};
use claw_server::{
    AppState, build_router,
    config::{Behavior, Config, ServerMode},
};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tempfile::TempDir;
use tokio::{
    net::TcpListener,
    sync::{broadcast, mpsc},
    task::JoinHandle,
};

/// The first native release with profile targeting, which this wire test models.
fn current_native() -> NativeCapabilities {
    NativeCapabilities::from_browseros_version(Some("0.51.1.3"))
}

struct NativeProfiles {
    profiles: Mutex<Vec<Value>>,
    windows: Mutex<Vec<Value>>,
    events: broadcast::Sender<Arc<CdpEvent>>,
    targeted: TargetedEvents,
}

impl NativeProfiles {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            profiles: Mutex::new(vec![
                loaded_engineering_profile(),
                json!({"browserProfileId":"native-ops", "name":"Operations",
                    "directory":"Synthetic-Ops", "loaded":false}),
                original_profile(),
            ]),
            // Engineering's window is the focused one; the original profile has its own.
            windows: Mutex::new(
                [11, 12]
                    .into_iter()
                    .map(|id| {
                        json!({"windowId":id, "windowType":"normal", "bounds":{},
                        "isActive":id == 11, "isVisible":true, "tabCount":0,
                        "browserProfileId":"native-eng", "liveBrowserContextId":"ctx-eng"})
                    })
                    .chain([json!({"windowId":21, "windowType":"normal", "bounds":{},
                        "isActive":false, "isVisible":true, "tabCount":0,
                        "browserProfileId":"native-default", "liveBrowserContextId":"ctx-default"})])
                    .collect(),
            ),
            events: broadcast::channel(8).0,
            targeted: TargetedEvents::default(),
        })
    }
}

/// The browser's original profile: directory "Default", renamed by the user.
fn original_profile() -> Value {
    json!({"browserProfileId":"native-default", "name":"Personal",
        "directory":"Default", "loaded":true, "browserContextId":"ctx-default"})
}

fn loaded_engineering_profile() -> Value {
    json!({"browserProfileId":"native-eng", "name":"Engineering",
        "directory":"Synthetic-Eng", "loaded":true, "browserContextId":"ctx-eng"})
}

impl CdpConnection for NativeProfiles {
    fn send<'a>(
        &'a self,
        method: &'a str,
        params: Value,
        session: Option<&'a SessionId>,
    ) -> BoxFuture<'a, Result<Value, CdpError>> {
        self.send_at_epoch(1, method, params, session)
    }

    fn send_at_epoch<'a>(
        &'a self,
        expected_epoch: u64,
        method: &'a str,
        params: Value,
        _session: Option<&'a SessionId>,
    ) -> BoxFuture<'a, Result<Value, CdpError>> {
        Box::pin(async move {
            // This transport never reconnects. There is no await between checking
            // its fixed epoch and applying the synchronous synthetic operation.
            if expected_epoch != 1 {
                return Err(CdpError::ConnectionEpochChanged {
                    expected: expected_epoch,
                    actual: 1,
                });
            }
            match method {
                "Browser.getProfiles" => Ok(json!({"profiles":self.profiles.lock()
                    .unwrap_or_else(|p| p.into_inner()).clone()})),
                "Browser.loadProfile" => {
                    let mut profiles = self.profiles.lock().unwrap_or_else(|p| p.into_inner());
                    let profile = profiles
                        .iter_mut()
                        .find(|profile| profile["browserProfileId"] == params["browserProfileId"])
                        .ok_or_else(|| CdpError::Protocol {
                            code: -1,
                            message: "synthetic profile missing".into(),
                        })?;
                    let initiated = profile["loaded"] == false;
                    profile["loaded"] = json!(true);
                    profile["browserContextId"] = json!("ctx-ops");
                    Ok(json!({"profile":profile, "loaded":initiated}))
                }
                "Browser.getWindows" => Ok(json!({"windows":self.windows.lock()
                    .unwrap_or_else(|p| p.into_inner()).clone()})),
                "Browser.getTabs" => Ok(json!({"tabs":[]})),
                "Browser.getTabGroups" => Ok(json!({"groups":[]})),
                "Target.detachFromTarget" => Ok(json!({})),
                _ => Err(CdpError::Protocol {
                    code: -1,
                    message: format!("unexpected synthetic method {method}"),
                }),
            }
        })
    }

    fn send_raw_json<'a>(
        &'a self,
        method: &'a str,
        params: &'a str,
        session: Option<&'a SessionId>,
    ) -> BoxFuture<'a, Result<String, CdpError>> {
        self.send_raw_json_at_epoch(1, method, params, session)
    }

    fn send_raw_json_at_epoch<'a>(
        &'a self,
        expected_epoch: u64,
        method: &'a str,
        params: &'a str,
        session: Option<&'a SessionId>,
    ) -> BoxFuture<'a, Result<String, CdpError>> {
        Box::pin(async move {
            let params = serde_json::from_str(params).map_err(|error| CdpError::Protocol {
                code: -1,
                message: error.to_string(),
            })?;
            Ok(self
                .send_at_epoch(expected_epoch, method, params, session)
                .await?
                .to_string())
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

struct HttpPeer {
    client: reqwest::Client,
    url: String,
    task: JoinHandle<std::io::Result<()>>,
    _dir: TempDir,
}

impl HttpPeer {
    async fn desktop() -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let config = Config {
            server_port: 9200,
            cdp_port: 49337,
            proxy_port: None,
            resources_dir: dir.path().join("resources"),
            browserclaw_dir: dir.path().join("claw"),
            session_idle: Duration::from_secs(300),
            session_complete_idle: Duration::from_secs(300),
            mcp_transport_idle: Duration::from_secs(300),
            session_retention: Duration::from_secs(7_200),
            session_sweep_interval: Duration::from_secs(60),
            replay_retention_days: 7,
            dev_mode: false,
            native: claw_server::config::NativeIdentity {
                capabilities: current_native(),
                asserted: false,
            },
            mode: ServerMode::Desktop,
            behavior: Behavior::defaults(ServerMode::Desktop),
            behavior_ignored: Vec::new(),
        };
        let state = AppState::new_with_home(Arc::new(config), dir.path().join("home")).await?;
        let native = NativeProfiles::new();
        state
            .browser
            .set_session_for_testing(BrowserSession::new_with_native(
                native,
                BrowserSessionHooks::default(),
                current_native(),
            ))
            .await;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}/mcp", listener.local_addr()?);
        let router = build_router(state);
        let task = tokio::spawn(async move { axum::serve(listener, router).await });
        Ok(Self {
            client: reqwest::Client::builder()
                .timeout(Duration::from_secs(5))
                .build()?,
            url,
            task,
            _dir: dir,
        })
    }

    async fn request(&self, method: &str, mut params: Value) -> anyhow::Result<Value> {
        self.request_with_tool_errors(method, &mut params, false)
            .await
    }

    async fn request_with_tool_errors(
        &self,
        method: &str,
        params: &mut Value,
        allow_tool_errors: bool,
    ) -> anyhow::Result<Value> {
        // Each modern stateless request supplies protocol metadata, while the
        // returned application handle carries task binding across HTTP requests.
        params["_meta"] = json!({
            "io.modelcontextprotocol/protocolVersion":"2026-07-28",
            "io.modelcontextprotocol/clientCapabilities":{},
            "io.modelcontextprotocol/clientInfo":{"name":"Codex", "version":"synthetic"}
        });
        let mut request = self
            .client
            .post(&self.url)
            .header("accept", "application/json, text/event-stream")
            .header("mcp-protocol-version", "2026-07-28")
            .header("mcp-method", method);
        if method == "tools/call" {
            request = request.header("mcp-name", params["name"].as_str().unwrap_or_default());
        }
        let response = request
            .json(&json!({"jsonrpc":"2.0", "id":1,
            "method":method, "params":params}))
            .send()
            .await?;
        let status = response.status();
        let body = response.text().await?;
        assert_eq!(status, reqwest::StatusCode::OK, "{body}");
        let encoded = body
            .lines()
            .find_map(|line| line.strip_prefix("data:"))
            .unwrap_or(&body);
        let value: Value = serde_json::from_str(encoded.trim())?;
        assert!(value["error"].is_null(), "{value}");
        // An MCP tool refusal travels inside a successful JSON-RPC response.
        if allow_tool_errors {
            return Ok(value["result"].clone());
        }
        assert_ne!(value["result"]["isError"], true, "{value}");
        Ok(value["result"].clone())
    }
}

impl Drop for HttpPeer {
    fn drop(&mut self) {
        // Only this disposable HTTP listener is owned here; no daemon or live
        // browser process is started or stopped by these wire regressions.
        self.task.abort();
    }
}

#[path = "playwright/browser_target_wire.rs"]
mod playwright;
