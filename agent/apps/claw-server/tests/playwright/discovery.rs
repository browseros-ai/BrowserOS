//! Exercise both HTTP protocols and the stdio codec against the same desktop settings.

use super::*;
use anyhow::Context;
use claw_server::api::mcp::browser_mcp_service;
use claw_server::services::{agent_settings::HumanHelp, decisions::Decisions};
use rmcp::{RoleServer, service::RunningService};
use tokio::io::{AsyncBufReadExt, BufReader, DuplexStream};
use tokio::time::timeout;

const LIST_CHANGED: &str = "notifications/tools/list_changed";
const DEADLINE: Duration = Duration::from_secs(5);

/// Use rmcp's stdio server and line framing on a private byte stream.
struct Stdio {
    server: RunningService<RoleServer, ClawMcpService>,
    client: BufReader<DuplexStream>,
}

impl Stdio {
    async fn open(app: &TestApp) -> anyhow::Result<Self> {
        let (mut client, transport) = tokio::io::duplex(64 * 1024);
        let init = json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": { "name": "Codex", "version": "1.0" }
            }
        });
        client.write_all(format!("{init}\n").as_bytes()).await?;
        let service = browser_mcp_service(app.state.clone());
        let server = timeout(DEADLINE, rmcp::serve_server(service, transport)).await??;
        let mut peer = Self {
            server,
            client: BufReader::new(client),
        };
        assert_eq!(
            peer.read().await?["result"]["capabilities"]["tools"]["listChanged"],
            true
        );
        peer.client
            .write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n")
            .await?;
        Ok(peer)
    }

    async fn list(&mut self, request: &Value) -> anyhow::Result<Value> {
        self.client
            .write_all(format!("{request}\n").as_bytes())
            .await?;
        self.read().await
    }

    async fn read(&mut self) -> anyhow::Result<Value> {
        let mut line = String::new();
        timeout(DEADLINE, self.client.read_line(&mut line)).await??;
        Ok(serde_json::from_str(&line)?)
    }
}

async fn desktop(native: NativeCapabilities, worker: bool) -> anyhow::Result<TestApp> {
    let mut app = playwright_app_with_native(native).await?;
    let endpoint = worker.then(|| "http://127.0.0.1:0/".parse()).transpose()?;
    app.state.decisions = Arc::new(Decisions::new(endpoint));
    app.router = build_router(app.state.clone());
    Ok(app)
}

fn assert_only_run(reply: &Value, help: bool, pursue: bool) -> anyhow::Result<()> {
    let tools = reply["result"]["tools"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("tools missing: {reply}"))?;
    assert_eq!(tools.len(), 1, "{reply}");
    assert_eq!(tools[0]["name"], "run", "{reply}");
    let description = tools[0]["description"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("run description missing: {reply}"))?;
    for (method, expected) in [
        ("neo.requestHelp(", help),
        ("neo.awaitHelp(", help),
        ("neo.pursue(", pursue),
    ] {
        assert_eq!(
            description.contains(method),
            expected,
            "{method}: {description}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn list_and_admission_agree_for_every_desktop_gate_combination() -> anyhow::Result<()> {
    for native in [
        NativeCapabilities::default(),
        NativeCapabilities::from_browseros_version(Some("0.51.1.2")),
        current_native(),
    ] {
        for worker in [false, true] {
            let app = desktop(native, worker).await?;
            let session = initialize_mcp_with(&app, |_| {}).await?;
            let gates = [(true, false), (false, false), (false, true), (true, true)];
            for (index, (help, ultrafast)) in gates.into_iter().enumerate() {
                app.state
                    .agent_settings
                    .set_human_help(HumanHelp::from_enabled(help))
                    .await?;
                app.state.ultrafast.set(ultrafast);
                let pursue = ultrafast && worker;
                let modern =
                    stateless_mcp_request(&app.router, "tools/list", json!({}), None).await?;
                assert_only_run(&modern, help, pursue)?;

                let list = json!({ "jsonrpc": "2.0", "id": index+2, "method": "tools/list", "params": {} });
                let (status, _, legacy) = request_json_with_headers(
                    &app.router,
                    "POST",
                    "/mcp",
                    Some(list.clone()),
                    &[("mcp-session-id", &session)],
                )
                .await?;
                assert_eq!(status, StatusCode::OK, "{legacy}");
                assert_only_run(&legacy, help, pursue)?;

                let mut stdio = Stdio::open(&app).await?;
                assert_only_run(&stdio.list(&list).await?, help, pursue)?;
                assert!(stdio.server.service().get_tool("run").is_some());
                for (tool, arguments, method) in retired_host_calls() {
                    assert!(stdio.server.service().get_tool(tool).is_none(), "{tool}");
                    let refusal = stateless_mcp_request(
                        &app.router,
                        "tools/call",
                        json!({"name":tool, "arguments":arguments}),
                        None,
                    )
                    .await?;
                    assert_eq!(refusal["result"]["isError"], true, "{refusal}");
                    assert!(
                        refusal["result"]["content"][0]["text"]
                            .as_str()
                            .is_some_and(|text| text.contains(method)),
                        "{refusal}"
                    );
                    assert!(
                        refusal["result"]["_meta"]["com.browseros.neo/session"].is_null(),
                        "{refusal}"
                    );
                }
                // Only the old HTTP handshake registers a session. Listing tools and
                // refusing calls must leave that session untouched and create no new one.
                assert_eq!(app.state.sessions.count().await, 1);
                assert_eq!(app.state.sessions.used_count().await, 0);
                stdio.server.cancel().await?;
            }
        }
    }
    Ok(())
}

async fn modern_subscription(router: &Router) -> anyhow::Result<McpSseStream> {
    let request = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header(header::HOST, "localhost")
        .header(header::ACCEPT, "application/json, text/event-stream")
        .header(header::CONTENT_TYPE, "application/json")
        .header("mcp-protocol-version", "2026-07-28")
        .header("mcp-method", "subscriptions/listen")
        .body(Body::from(
            json!({
                "jsonrpc": "2.0", "id": 1, "method": "subscriptions/listen",
                "params": {
                    "_meta": {
                        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                        "io.modelcontextprotocol/clientCapabilities": {}
                    },
                    "notifications": {"toolsListChanged": true}
                }
            })
            .to_string(),
        ))?;
    let response = timeout(DEADLINE, router.clone().oneshot(request)).await??;
    assert_eq!(response.status(), StatusCode::OK);
    let mut stream = McpSseStream {
        body: response.into_body().into_data_stream(),
        pending: Vec::new(),
    };
    let ack = timeout(
        DEADLINE,
        stream.next_method("notifications/subscriptions/acknowledged"),
    )
    .await??;
    assert_eq!(ack["params"]["notifications"]["toolsListChanged"], true);
    Ok(stream)
}

#[tokio::test]
async fn connected_clients_hear_each_gate_change_without_reconnecting() -> anyhow::Result<()> {
    let app = desktop(current_native(), true).await?;
    let session = initialize_playwright_mcp(&app).await?;
    let mut legacy = McpSseStream::open(&app.router, &session).await?;
    let mut modern = modern_subscription(&app.router).await?;
    let mut stdio = Stdio::open(&app).await?;
    // Change one switch at a time and re-list over the same connection after each notice.
    let gates = [(false, false), (false, true), (true, true), (true, false)];
    for (index, (help, ultrafast)) in gates.into_iter().enumerate() {
        if app.state.ultrafast.is_on() != ultrafast {
            app.state.ultrafast.set(ultrafast);
        } else {
            let (status, _) = request_json(
                &app.router,
                "PUT",
                "/api/v1/settings/agent",
                Some(json!({"humanHelpEnabled": help})),
            )
            .await?;
            assert_eq!(status, StatusCode::OK);
        }
        timeout(DEADLINE, legacy.next_method(LIST_CHANGED))
            .await
            .context("2025 HTTP notice")??;
        timeout(DEADLINE, modern.next_method(LIST_CHANGED))
            .await
            .context("2026 HTTP notice")??;
        assert_eq!(
            stdio.read().await.context("stdio notice")?["method"],
            LIST_CHANGED
        );
        let list = json!({ "jsonrpc":"2.0", "id": index+2, "method":"tools/list", "params":{} });
        assert_only_run(&stdio.list(&list).await?, help, ultrafast)?;
    }
    stdio.server.cancel().await?;
    Ok(())
}
