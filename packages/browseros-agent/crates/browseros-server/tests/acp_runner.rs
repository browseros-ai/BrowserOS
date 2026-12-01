//! The production Agent across its subprocess boundary. The fake launcher replays ACP
//! exactly as a child would, including a tool update received after a cancelled response.

#![cfg(unix)]

mod chat_support;
mod support;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::Result;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use browseros_server::agent::{Agent, AgentRuntime};
use browseros_server::browser::Browser;
use browseros_server::store::{AgentPatch, Edit, NewAgent};
use browseros_server::turn::{
    AgentKind, Attachment, ChatErrorCode, EventSink, FinishReason, Mode, Target, TurnContext,
    TurnEnd, TurnEvent, TurnInput, TurnRunner, UiMessage,
};
use chat_support::{Events, PATIENCE, chunk, chunk_types};
use serde_json::{Value, json};
use support::{EXTENSION_ORIGIN, TestOptions, TestServer, body_json, body_text};
use tokio_util::sync::CancellationToken;

/// Nothing listens on the discard port, so a call sent to this proxy fails to connect.
const CLOSED_PROXY: &str = "http://127.0.0.1:9";
const PROXY_VARS: [&str; 6] = [
    "HTTP_PROXY",
    "http_proxy",
    "HTTPS_PROXY",
    "https_proxy",
    "ALL_PROXY",
    "all_proxy",
];

struct Fixture {
    server: TestServer,
    runtime: AgentRuntime,
}

impl Fixture {
    async fn new() -> Result<Self> {
        let state = tempfile::tempdir()?;
        let root = state.path().join("fake adapter");
        std::fs::create_dir(&root)?;
        let launcher = root.join("launcher.py");
        for name in [
            "launcher.py",
            "success.ndjson",
            "cancel.ndjson",
            "auth.ndjson",
            "claude-model-rejected.ndjson",
            "codex-model-rejected.ndjson",
            "codex-model-unadvertised.ndjson",
        ] {
            std::fs::copy(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("tests/fixtures/acp")
                    .join(name),
                root.join(name),
            )?;
        }
        std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o700))?;
        // Both the in-process router and the built binary resolve Bun from the launch
        // resources. Give them the same stand-in so neither can start a real adapter.
        let bin = state.path().join("resources/bin/third_party");
        std::fs::create_dir_all(&bin)?;
        std::os::unix::fs::symlink(&launcher, bin.join("bun"))?;
        let server = TestServer::in_dir(
            TestOptions {
                browser_replies: Some(Vec::new()),
                ..TestOptions::default()
            },
            state,
        )
        .await?;
        let runtime = AgentRuntime {
            bun: Some(launcher),
            state_dir: server.state_dir().join("agents"),
        };
        Ok(Self { server, runtime })
    }

    fn agent(&self) -> Agent {
        let (browser, _) = Browser::scripted(Vec::new());
        Agent::new(
            self.server.app.models.clone(),
            browser,
            self.server.app.store.clone(),
            self.runtime.clone(),
        )
    }

    async fn target(&self, kind: AgentKind) -> Result<Target> {
        let row = self
            .server
            .app
            .store
            .agents()
            .create(NewAgent {
                kind,
                name: "Fixture".into(),
                model_id: Some("first-model".into()),
                reasoning_effort: None,
                working_directory: None,
            })
            .await?;
        Ok(Target::Coding {
            kind,
            agent_id: row.id,
        })
    }

    fn session_dir(&self) -> PathBuf {
        self.runtime.state_dir.join("sessions")
    }

    fn calls(&self) -> Result<Vec<Value>> {
        let lines =
            std::fs::read_to_string(self.server.state_dir().join("fake adapter/calls.ndjson"))?;
        lines
            .lines()
            .map(|line| serde_json::from_str(line).map_err(Into::into))
            .collect()
    }

    async fn serve(&self) -> Result<(tokio::process::Child, String, PathBuf)> {
        self.serve_with(&[]).await
    }

    /// `serve`, with the server's proxy variables exactly `proxy_env` and none inherited.
    async fn serve_with(
        &self,
        proxy_env: &[(&str, &str)],
    ) -> Result<(tokio::process::Child, String, PathBuf)> {
        let root = self.server.state_dir();
        let resources = root.join("resources");
        let port = std::net::TcpListener::bind("127.0.0.1:0")?
            .local_addr()?
            .port();
        let config = root.join("launch.json");
        let state = root.join("subprocess");
        std::fs::write(
            &config,
            json!({
                "ports": {"server": port, "cdp": 1},
                "directories": {"resources": resources, "execution": root.join("execution")}
            })
            .to_string(),
        )?;
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_browseros_server"));
        for var in PROXY_VARS.into_iter().chain(["NO_PROXY", "no_proxy"]) {
            command.env_remove(var);
        }
        let child = command
            .envs(proxy_env.iter().copied())
            .arg("--config")
            .arg(&config)
            .env("BROWSEROS_DIR", &state)
            .env("BROWSEROS_BROWSER", "off")
            .env_remove("BROWSEROS_USE_MOCK_LLM")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let base = format!("http://127.0.0.1:{port}");
        tokio::time::timeout(Duration::from_secs(10), async {
            while !reqwest::get(format!("{base}/system/health"))
                .await
                .is_ok_and(|r| r.status().is_success())
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await?;
        Ok((child, base, state))
    }

    async fn chat(&self, agent_id: &str, conversation: uuid::Uuid, message: &str) -> Events {
        let request = self.server.json(
            Method::POST,
            "/chat",
            &json!({
                "conversationId": conversation,
                "target": {"type": "codex", "agentId": agent_id},
                "message": message,
            }),
        );
        let response = self.server.send(request).await;
        assert_eq!(response.status(), StatusCode::OK);
        Events::of(response)
    }

    async fn codex(&self) -> Result<String> {
        let request = self.server.json(
            Method::POST,
            "/agents",
            &json!({"name": "Fixture", "type": "codex", "modelId": "first-model"}),
        );
        let response = self.server.send(request).await;
        assert_eq!(response.status(), StatusCode::CREATED);
        body_json(response).await["agent"]["id"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| anyhow::anyhow!("missing fixture agent id"))
    }

    async fn patch(&self, agent_id: &str, patch: &Value) -> Result<Value> {
        let request = self
            .server
            .json(Method::PUT, &format!("/agents/{agent_id}"), patch);
        let response = tokio::time::timeout(PATIENCE, self.server.send(request)).await?;
        assert_eq!(response.status(), StatusCode::OK);
        Ok(body_json(response).await)
    }

    async fn assert_stopped(&self, conversation: uuid::Uuid, stream: &mut Events) -> Result<()> {
        let state = self.server.get(&format!("/chat/{conversation}/state"));
        let state = body_json(self.server.send(state).await).await;
        assert_eq!(
            state["status"], "aborted",
            "agent settings request returned before Stop finished"
        );
        let tail = stream.rest().await;
        assert_eq!(chunk_types(&tail), ["tool-output-error", "abort", "[DONE]"]);
        assert_eq!(chunk(&tail[0])["errorText"], "Stopped");

        let history = self.server.get(&format!("/conversations/{conversation}"));
        let history = body_json(self.server.send(history).await).await;
        let parts = history["conversation"]["messages"][1]["parts"]
            .as_array()
            .ok_or_else(|| anyhow::anyhow!("missing persisted answer"))?;
        assert!(parts.iter().any(|part| part["errorText"] == "Stopped"));

        assert!(
            self.calls()?
                .iter()
                .any(|call| { call["args"] == json!(["sessions", "close", conversation]) })
        );
        assert!(!self.session_dir().join(conversation.to_string()).exists());
        Ok(())
    }
}

fn private_mcp_request(mcp_url: &str) -> Result<Request<Body>> {
    let url = reqwest::Url::parse(mcp_url)?;
    Ok(Request::builder()
        .method(Method::POST)
        .uri(url.path())
        .header(
            header::HOST,
            &url[url::Position::BeforeHost..url::Position::AfterPort],
        )
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json, text/event-stream")
        .header("MCP-Protocol-Version", "2025-11-25")
        .body(Body::from(
            json!({
                "jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": {
                    "protocolVersion": "2025-11-25",
                    "capabilities": {},
                    "clientInfo": {"name": "acpx-test", "version": "1"},
                },
            })
            .to_string(),
        ))?)
}

#[tokio::test]
async fn deleting_an_agent_stops_its_turn_and_retires_its_session() -> Result<()> {
    let fixture = Fixture::new().await?;
    let agent = fixture.codex().await?;
    let conversation = uuid::Uuid::new_v4();
    let mut stream = fixture.chat(&agent, conversation, "cancel this turn").await;
    stream.until("tool-input-available").await;

    // Use the address written for this turn's subprocess. A valid native request must
    // work before deletion so the 404 below proves that the turn's lease was revoked.
    let config: Value = serde_json::from_slice(&std::fs::read(
        fixture
            .session_dir()
            .join(conversation.to_string())
            .join("mcp.json"),
    )?)?;
    let mcp_url = config["mcpServers"][0]["url"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("missing turn MCP URL"))?;
    let active = fixture.server.send(private_mcp_request(mcp_url)?).await;
    assert_eq!(
        active.status(),
        StatusCode::OK,
        "{}",
        body_text(active).await
    );

    let delete = fixture
        .server
        .request(Method::DELETE, &format!("/agents/{agent}"))
        .body(Body::empty())?;
    let response = tokio::time::timeout(PATIENCE, fixture.server.send(delete)).await?;
    let status = response.status();
    let payload = body_json(response).await;
    assert_eq!(status, StatusCode::OK, "{payload}");
    assert_eq!(payload, json!({"success": true}));
    fixture.assert_stopped(conversation, &mut stream).await?;
    let refused = fixture.server.send(private_mcp_request(mcp_url)?).await;
    assert_eq!(refused.status(), StatusCode::NOT_FOUND);

    let mut retry = fixture.chat(&agent, conversation, "follow-up").await;
    let events = retry.until("error").await;
    let error = chunk(events.last().map(String::as_str).unwrap_or_default());
    let envelope: Value = serde_json::from_str(error["errorText"].as_str().unwrap_or_default())?;
    assert_eq!(envelope["error"]["code"], "provider_config");
    assert_eq!(
        envelope["error"]["message"],
        "Select a registered coding agent and retry."
    );
    assert_eq!(retry.next().await.as_deref(), Some("[DONE]"));
    Ok(())
}

#[tokio::test]
async fn the_next_turn_uses_the_edited_model_and_reseeds_conversation_history() -> Result<()> {
    let fixture = Fixture::new().await?;
    let agent = fixture.codex().await?;
    let conversation = uuid::Uuid::new_v4();
    let mut first = fixture
        .chat(&agent, conversation, "remember the first question")
        .await;
    assert_eq!(
        first.rest().await.last().map(String::as_str),
        Some("[DONE]")
    );

    let response = fixture
        .patch(&agent, &json!({"modelId": "edited-model"}))
        .await?;
    assert_eq!(response["agent"]["modelId"], "edited-model");
    let mut second = fixture.chat(&agent, conversation, "follow-up").await;
    assert_eq!(
        second.rest().await.last().map(String::as_str),
        Some("[DONE]")
    );

    let calls = fixture.calls()?;
    let models: Vec<&Value> = calls
        .iter()
        .filter(|call| call["operation"] == "set")
        .map(|call| &call["args"])
        .collect();
    assert_eq!(
        models,
        [
            &json!(["set", "-s", conversation, "--", "model", "first-model"]),
            &json!(["set", "-s", conversation, "--", "model", "edited-model"]),
        ],
    );
    let prompt = calls
        .iter()
        .rev()
        .find_map(|call| call["prompt"].as_str())
        .ok_or_else(|| anyhow::anyhow!("acpx did not receive a prompt"))?;
    assert!(
        prompt.contains("User: remember the first question"),
        "{prompt}"
    );
    assert!(prompt.contains("Assistant:"), "{prompt}");
    assert!(prompt.contains("follow-up"), "{prompt}");
    Ok(())
}

#[tokio::test]
async fn editing_an_agents_model_stops_its_active_turn() -> Result<()> {
    let fixture = Fixture::new().await?;
    let agent = fixture.codex().await?;
    let conversation = uuid::Uuid::new_v4();
    let mut stream = fixture.chat(&agent, conversation, "cancel this turn").await;
    stream.until("tool-input-available").await;

    let response = fixture
        .patch(&agent, &json!({"modelId": "edited-model"}))
        .await?;
    assert_eq!(response["agent"]["modelId"], "edited-model");
    fixture.assert_stopped(conversation, &mut stream).await
}

#[tokio::test]
async fn renaming_an_agent_keeps_its_turn_and_session() -> Result<()> {
    let fixture = Fixture::new().await?;
    let agent = fixture.codex().await?;
    let conversation = uuid::Uuid::new_v4();
    let mut stream = fixture.chat(&agent, conversation, "cancel this turn").await;
    stream.until("tool-input-available").await;

    let response = fixture.patch(&agent, &json!({"name": "Renamed"})).await?;
    assert_eq!(response["agent"]["name"], "Renamed");
    let state = fixture.server.get(&format!("/chat/{conversation}/state"));
    assert_eq!(
        body_json(fixture.server.send(state).await).await["status"],
        "running"
    );
    assert!(
        fixture
            .session_dir()
            .join(conversation.to_string())
            .exists()
    );
    assert!(
        !fixture
            .calls()?
            .iter()
            .any(|call| call["args"][1] == "close")
    );

    let stop = fixture
        .server
        .request(Method::POST, &format!("/chat/{conversation}/stop"))
        .body(Body::empty())?;
    assert_eq!(
        body_json(fixture.server.send(stop).await).await,
        json!({"stopped": true})
    );
    assert_eq!(
        chunk_types(&stream.rest().await),
        ["tool-output-error", "abort", "[DONE]"]
    );
    Ok(())
}

/// Cleans up only the sleeper created by this fixture, including after a failed assertion.
struct FixtureOwner(PathBuf);

impl FixtureOwner {
    fn pid(&self) -> Result<String> {
        Ok(std::fs::read_to_string(&self.0)?
            .parse::<u32>()?
            .to_string())
    }
}

impl Drop for FixtureOwner {
    fn drop(&mut self) {
        if let Ok(pid) = self.pid() {
            let _ = Command::new("/bin/kill")
                .args(["-TERM", &pid])
                .stderr(Stdio::null())
                .status();
        }
    }
}

fn alive(pid: &str) -> Result<bool> {
    let output = Command::new("ps")
        .args(["-p", pid, "-o", "stat="])
        .stderr(Stdio::null())
        .output()?;
    // A detached sleeper may be a zombie until the adopter reaps it.
    Ok(output.status.success()
        && !String::from_utf8(output.stdout)?
            .trim_start()
            .starts_with('Z'))
}

async fn wait_for_owner_exit(pid: &str) -> Result<()> {
    tokio::time::timeout(Duration::from_secs(2), async {
        while alive(pid)? {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Ok(())
    })
    .await?
}

fn input(text: &str) -> Result<TurnInput> {
    let messages: Vec<UiMessage> = serde_json::from_value(json!([
        {"id":"1", "role":"assistant", "parts":[{"type":"text","text":"earlier reply"}]},
        {"id":"2", "role":"user", "parts":[{"type":"text","text":text}]}
    ]))?;
    Ok(TurnInput {
        conversation: uuid::Uuid::new_v4(),
        history: messages.into(),
        context: TurnContext {
            mode: Mode::Chat,
            window_id: None,
            active_tab: None,
            selected_tabs: Vec::new(),
            selected_text: None,
            user_system_prompt: None,
            working_dir: None,
            supports_reasoning: false,
        },
        attachments: Vec::new(),
        ephemeral: false,
    })
}

#[tokio::test]
async fn replies_follow_prompt_id_and_tools_are_sealed_after_input() -> Result<()> {
    let fixture = Fixture::new().await?;
    let agent = fixture.agent();
    let target = fixture.target(AgentKind::Codex).await?;
    let mut events = Vec::new();
    let end = agent
        .run_turn(
            &target,
            &input("read the fixture")?,
            &mut events,
            &CancellationToken::new(),
        )
        .await;
    assert_eq!(end, TurnEnd::Done(FinishReason::Stop));
    assert_eq!(events.first(), Some(&TurnEvent::StepStart));
    assert_eq!(events.last(), Some(&TurnEvent::StepEnd));

    let text: String = events
        .iter()
        .filter_map(|event| match event {
            TurnEvent::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(text.contains("☂ violet-otter-813"));
    let finished: Vec<_> = events
        .iter()
        .filter(|event| match event {
            TurnEvent::ToolStarted { id, .. }
            | TurnEvent::ToolInput { id, .. }
            | TurnEvent::ToolDone { id, .. } => id.0 == "already-finished",
            _ => false,
        })
        .collect();
    assert!(matches!(finished.as_slice(), [
        TurnEvent::ToolStarted { .. },
        TurnEvent::ToolInput { input: Value::Null, .. },
        TurnEvent::ToolDone { result: Ok(value), .. },
    ] if value == "done"));
    Ok(())
}

async fn create_fixture_agent(client: &reqwest::Client, base: &str) -> Result<Value> {
    let response: Value = client
        .post(format!("{base}/agents"))
        .header("Origin", EXTENSION_ORIGIN)
        .json(&json!({"name":"Fixture", "type":"codex"}))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    Ok(response["agent"]["id"].clone())
}

/// The coding agent reaches the private MCP endpoint on 127.0.0.1 and its model over the
/// person's proxy, so acpx keeps every proxy variable and gets loopback in both `no_proxy`s.
#[tokio::test]
async fn acpx_keeps_the_proxy_and_bypasses_it_for_loopback() -> Result<()> {
    let fixture = Fixture::new().await?;
    let mut env = vec![("no_proxy", " .corp.example , 127.0.0.1")];
    env.extend(PROXY_VARS.map(|var| (var, CLOSED_PROXY)));
    let (mut child, base, _) = fixture.serve_with(&env).await?;
    let client = reqwest::Client::new();
    let agent_id = create_fixture_agent(&client, &base).await?;
    client
        .post(format!("{base}/chat"))
        .header("Origin", EXTENSION_ORIGIN)
        .json(&json!({
            "conversationId": uuid::Uuid::new_v4(),
            "target": {"type":"codex", "agentId":agent_id},
            "message": "read the fixture",
        }))
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    shutdown_server(&client, &base, &mut child).await?;

    let no_proxy = ".corp.example,127.0.0.1,localhost,::1";
    let mut expected = json!({ "NO_PROXY": no_proxy, "no_proxy": no_proxy });
    for var in PROXY_VARS {
        expected[var] = json!(CLOSED_PROXY);
    }
    let calls: Vec<Value> = fixture
        .calls()?
        .into_iter()
        .filter(|call| call.get("operation").is_some())
        .collect();
    assert!(calls.iter().any(|call| call["operation"] == "prompt"));
    for call in &calls {
        assert_eq!(call["proxy_env"], expected, "{}", call["args"]);
    }
    Ok(())
}

#[tokio::test]
async fn codex_service_refusal_fails_without_storing_diagnostics_as_an_answer() -> Result<()> {
    let fixture = Fixture::new().await?;
    std::fs::write(
        fixture
            .server
            .state_dir()
            .join("fake adapter/probe-include-refused"),
        "",
    )?;
    let (mut child, base, _) = fixture.serve().await?;
    let client = reqwest::Client::new();
    let agent: Value = client
        .post(format!("{base}/agents"))
        .header("Origin", EXTENSION_ORIGIN)
        .json(&json!({"name":"Fixture", "type":"codex", "modelId":"gpt-6.1-terra"}))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let conversation = uuid::Uuid::new_v4();
    let stream = client
        .post(format!("{base}/chat"))
        .header("Origin", EXTENSION_ORIGIN)
        .json(&json!({
            "conversationId": conversation,
            "target": {"type":"codex", "agentId":agent["agent"]["id"]},
            "message": "Open amazon.com in current tab and add sensodyne toothpaste to cart",
        }))
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    let state: Value = client
        .get(format!("{base}/chat/{conversation}/state"))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(state["status"], "failed", "{stream}");
    let card = stream
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|chunk| chunk["type"] == "error")
        .ok_or_else(|| anyhow::anyhow!("missing error chunk"))?;
    let envelope: Value = serde_json::from_str(card["errorText"].as_str().unwrap_or_default())?;
    assert_eq!(envelope["error"]["code"], "provider_config");
    assert!(
        envelope["error"]["message"]
            .as_str()
            .is_some_and(|m| m.contains("gpt-6.1-terra"))
    );
    assert!(!stream.contains("text-delta"), "{stream}");
    let history: Value = client
        .get(format!("{base}/conversations/{conversation}"))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let messages = history["conversation"]["messages"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("missing stored conversation"))?;
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert_eq!(messages[0]["role"], "user");

    let probe: Value = client
        .post(format!("{base}/acpx/probe"))
        .header("Origin", EXTENSION_ORIGIN)
        .json(&json!({"type":"codex"}))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(probe["models"][1]["id"], "gpt-6.1-terra");
    assert_eq!(
        probe["models"][1]["description"],
        "This model was previously refused by Codex. Choose Agent default or another model if you still use the same sign-in."
    );
    shutdown_server(&client, &base, &mut child).await?;
    Ok(())
}

#[tokio::test]
async fn refused_model_controls_name_the_model_in_a_configuration_error() -> Result<()> {
    let fixture = Fixture::new().await?;
    let agent = fixture.agent();
    for (kind, model) in [
        (AgentKind::Codex, "gpt-6.1-terra"),
        (AgentKind::Claude, "claude-invalid-f11-example"),
    ] {
        let row = fixture
            .server
            .app
            .store
            .agents()
            .create(NewAgent {
                kind,
                name: "Fixture".into(),
                model_id: Some(model.into()),
                reasoning_effort: None,
                working_directory: None,
            })
            .await?;
        let end = agent
            .run_turn(
                &Target::Coding {
                    kind,
                    agent_id: row.id,
                },
                &input("read the fixture")?,
                &mut Vec::new(),
                &CancellationToken::new(),
            )
            .await;
        assert!(matches!(end, TurnEnd::Failed(error)
            if error.code == ChatErrorCode::ProviderConfig && error.message.contains(model)));
    }
    assert!(
        !fixture
            .calls()?
            .iter()
            .any(|call| call["operation"] == "prompt")
    );
    Ok(())
}

#[tokio::test]
async fn codex_keeps_quoted_diagnostics_and_fails_on_unstructured_service_errors() -> Result<()> {
    let fixture = Fixture::new().await?;
    std::fs::write(
        fixture
            .server
            .state_dir()
            .join("fake adapter/probe-include-refused"),
        "",
    )?;
    let agent = fixture.agent();
    let target = fixture.target(AgentKind::Codex).await?;
    let cancel = CancellationToken::new();
    let mut events = Vec::new();
    let end = agent
        .run_turn(&target, &input("quote a diagnostic")?, &mut events, &cancel)
        .await;
    assert_eq!(end, TurnEnd::Done(FinishReason::Stop));
    assert!(events.iter().any(|event| matches!(
        event,
        TurnEvent::Text(text) if text.contains("model_not_found")
    )));
    let probe = agent.probe(AgentKind::Codex, Duration::from_secs(5)).await;
    assert!(
        probe
            .models
            .iter()
            .any(|model| model.id == "gpt-6.1-terra" && model.description.is_none())
    );

    for (prompt, code) in [
        ("legacy service failure", ChatErrorCode::ProviderUnavailable),
        ("legacy quota failure", ChatErrorCode::RateLimited),
        ("legacy authentication failure", ChatErrorCode::AuthFailed),
    ] {
        events.clear();
        let end = agent
            .run_turn(&target, &input(prompt)?, &mut events, &cancel)
            .await;
        assert!(matches!(end, TurnEnd::Failed(error) if error.code == code));
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, TurnEvent::Text(_)))
        );
    }
    Ok(())
}

async fn turn_with_owner(
    client: &reqwest::Client,
    base: &str,
    state: &Path,
    agent_id: &Value,
    message: &str,
) -> Result<(uuid::Uuid, FixtureOwner, String)> {
    let conversation = uuid::Uuid::new_v4();
    let owner = FixtureOwner(
        state
            .join("agents/sessions")
            .join(conversation.to_string())
            .join("owner.pid"),
    );
    let stream = client
        .post(format!("{base}/chat"))
        .header("Origin", EXTENSION_ORIGIN)
        .json(&json!({
            "conversationId": conversation,
            "target": {"type":"codex", "agentId":agent_id},
            "message": message,
        }))
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    assert!(alive(&owner.pid()?)?);
    Ok((conversation, owner, stream))
}

async fn shutdown_server(
    client: &reqwest::Client,
    base: &str,
    child: &mut tokio::process::Child,
) -> Result<()> {
    let started = Instant::now();
    client
        .post(format!("{base}/system/shutdown"))
        .send()
        .await?
        .error_for_status()?;
    let status = tokio::time::timeout(
        Duration::from_secs(4).saturating_sub(started.elapsed()),
        child.wait(),
    )
    .await??;
    assert_eq!(status.code(), Some(0));
    Ok(())
}

#[tokio::test]
async fn the_server_closes_idle_acpx_owners_and_stores_the_adapter_error() -> Result<()> {
    let fixture = Fixture::new().await?;
    let (mut child, base, state) = fixture.serve().await?;
    let client = reqwest::Client::new();
    let agent_id = create_fixture_agent(&client, &base).await?;
    let (conversation, owner, stream) = turn_with_owner(
        &client,
        &base,
        &state,
        &agent_id,
        "spawn a fixture owner and fail browser tools",
    )
    .await?;
    let pid = owner.pid()?;
    assert!(stream.contains("Real browser failure."));
    assert!(stream.contains("Fixture command failure."));
    let detail: Value = client
        .get(format!("{base}/conversations/{conversation}"))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let messages = detail["conversation"]["messages"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("missing conversation messages: {detail}"))?;
    let errors: Vec<_> = messages
        .iter()
        .filter_map(|message| message["parts"].as_array())
        .flatten()
        .filter(|part| part["state"] == "output-error")
        .filter_map(|part| part["errorText"].as_str())
        .collect();
    assert_eq!(errors.len(), 3);
    assert!(errors[0].starts_with("[UNTRUSTED_PAGE_CONTENT nonce=fixture"));
    assert!(errors[0].contains("Real browser failure."));
    assert!(errors[0].contains("[cut:"));
    assert!(errors[0].ends_with("[END_UNTRUSTED_PAGE_CONTENT nonce=fixture]"));
    assert!(errors[0].len() <= 64 * 1024);
    assert_eq!(errors[1], "Fixture command failure.");
    assert_eq!(errors[2], "The coding agent's tool failed.");

    client
        .delete(format!("{base}/conversations/{conversation}"))
        .header("Origin", EXTENSION_ORIGIN)
        .send()
        .await?
        .error_for_status()?;
    wait_for_owner_exit(&pid).await?;

    let (_, owner, _) =
        turn_with_owner(&client, &base, &state, &agent_id, "spawn a fixture owner").await?;
    let pid = owner.pid()?;
    shutdown_server(&client, &base, &mut child).await?;
    wait_for_owner_exit(&pid).await?;
    Ok(())
}

#[tokio::test]
async fn hanging_closes_leave_time_for_later_owners_within_the_shutdown_budget() -> Result<()> {
    let fixture = Fixture::new().await?;
    let (mut child, base, state) = fixture.serve().await?;
    let client = reqwest::Client::new();
    let agent_id = create_fixture_agent(&client, &base).await?;
    // The oldest session waits behind a full wave of newer, unresponsive closes.
    let (_, oldest, _) =
        turn_with_owner(&client, &base, &state, &agent_id, "spawn a fixture owner").await?;
    let mut stubborn = Vec::new();
    for _ in 0..16 {
        let (_, owner, _) = turn_with_owner(
            &client,
            &base,
            &state,
            &agent_id,
            "spawn a fixture owner that is stubborn",
        )
        .await?;
        stubborn.push(owner);
    }
    shutdown_server(&client, &base, &mut child).await?;
    for owner in &stubborn {
        assert!(owner.0.with_file_name("close-attempted").is_file());
    }
    wait_for_owner_exit(&oldest.pid()?).await?;
    Ok(())
}

#[tokio::test]
async fn restarting_reattaches_model_edits_and_delete_closes_the_same_owner() -> Result<()> {
    let fixture = Fixture::new().await?;
    let target = fixture.target(AgentKind::Codex).await?;
    let Target::Coding { agent_id, .. } = &target else {
        anyhow::bail!("expected coding target");
    };
    let input = input("next message")?;
    let name = input.conversation.to_string();
    let locator = fixture.session_dir().join(format!("{name}.json"));
    {
        let end = fixture
            .agent()
            .run_turn(&target, &input, &mut Vec::new(), &CancellationToken::new())
            .await;
        assert_eq!(end, TurnEnd::Done(FinishReason::Stop));
    }
    let route: Value = serde_json::from_slice(&std::fs::read(&locator)?)?;
    assert_eq!(route["adapter"], "codex");
    assert_eq!(route["agent_id"], *agent_id);
    assert!(
        route["mcp_url"]
            .as_str()
            .is_some_and(|url| url.ends_with(&format!("/mcp/{name}")))
    );

    fixture
        .server
        .app
        .store
        .agents()
        .update(
            agent_id,
            AgentPatch {
                model_id: Edit::Set("edited-model".into()),
                ..AgentPatch::default()
            },
        )
        .await?;
    let restarted = fixture.agent();
    let end = restarted
        .run_turn(&target, &input, &mut Vec::new(), &CancellationToken::new())
        .await;
    assert_eq!(end, TurnEnd::Done(FinishReason::Stop));
    restarted.end_session(input.conversation).await;

    let calls = fixture.calls()?;
    let models: Vec<&Value> = calls
        .iter()
        .filter(|call| call["operation"] == "set")
        .collect();
    assert_eq!(models.len(), 2);
    assert_eq!(
        models[0]["args"],
        json!(["set", "-s", name, "--", "model", "first-model"])
    );
    assert_eq!(
        models[1]["args"],
        json!(["set", "-s", name, "--", "model", "edited-model"])
    );
    let prompts: Vec<&str> = calls
        .iter()
        .filter_map(|call| call["prompt"].as_str())
        .collect();
    assert!(prompts[0].contains("earlier reply"));
    assert!(!prompts[1].contains("earlier reply"));
    for call in calls.iter().filter(|call| call["operation"].is_string()) {
        assert_eq!(call["adapter"], route["command"]);
        assert_eq!(call["cwd"], route["cwd"]);
    }
    let close = calls
        .last()
        .ok_or_else(|| anyhow::anyhow!("acpx had no calls"))?;
    assert_eq!(close["args"], json!(["sessions", "close", name]));
    assert!(!locator.exists());
    assert!(!fixture.session_dir().join(name).exists());
    Ok(())
}

struct StopAtTool {
    cancel: CancellationToken,
    events: Vec<TurnEvent>,
}

#[async_trait::async_trait]
impl EventSink for StopAtTool {
    async fn emit(&mut self, event: TurnEvent) {
        if matches!(event, TurnEvent::ToolInput { .. }) {
            self.cancel.cancel();
        }
        self.events.push(event);
    }
}

#[tokio::test]
async fn cancelling_waits_for_the_owner_and_discards_the_late_completion() -> Result<()> {
    let fixture = Fixture::new().await?;
    let agent = fixture.agent();
    let target = fixture.target(AgentKind::Codex).await?;
    let input = input("cancel this turn")?;
    let cancel = CancellationToken::new();
    let mut sink = StopAtTool {
        cancel: cancel.clone(),
        events: Vec::new(),
    };
    let end = tokio::time::timeout(
        Duration::from_secs(6),
        agent.run_turn(&target, &input, &mut sink, &cancel),
    )
    .await?;
    assert_eq!(end, TurnEnd::Stopped);
    assert!(
        sink.events
            .iter()
            .any(|event| matches!(event, TurnEvent::ToolInput { .. }))
    );
    assert!(
        !sink
            .events
            .iter()
            .any(|event| matches!(event, TurnEvent::ToolDone { .. } | TurnEvent::StepEnd))
    );

    let calls = fixture.calls()?;
    let prompt = calls
        .iter()
        .find(|call| call["operation"] == "prompt")
        .ok_or_else(|| anyhow::anyhow!("no prompt"))?;
    let cancel = calls
        .iter()
        .find(|call| call["operation"] == "cancel")
        .ok_or_else(|| anyhow::anyhow!("no cancellation"))?;
    assert_eq!(prompt["adapter"], cancel["adapter"]);
    assert_eq!(prompt["mcp"], cancel["mcp"]);
    assert_eq!(cancel["args"], json!(["cancel", "-s", input.conversation]));
    let pid = prompt["pid"]
        .as_u64()
        .ok_or_else(|| anyhow::anyhow!("no child pid"))?;
    assert!(
        !Command::new("/bin/kill")
            .args(["-0", &pid.to_string()])
            .stderr(Stdio::null())
            .status()?
            .success()
    );
    Ok(())
}

#[tokio::test]
async fn a_cancelled_prompt_that_loses_its_reply_retires_the_owner() -> Result<()> {
    let fixture = Fixture::new().await?;
    let agent = fixture.agent();
    let target = fixture.target(AgentKind::Codex).await?;
    let input = input("cancel this turn and lose the reply")?;
    let cancel = CancellationToken::new();
    let mut sink = StopAtTool {
        cancel: cancel.clone(),
        events: Vec::new(),
    };
    let end = tokio::time::timeout(
        Duration::from_secs(6),
        agent.run_turn(&target, &input, &mut sink, &cancel),
    )
    .await?;
    assert_eq!(end, TurnEnd::Stopped);
    assert!(
        fixture
            .calls()?
            .iter()
            .any(|call| { call["args"] == json!(["sessions", "close", input.conversation]) })
    );
    assert!(
        !fixture
            .session_dir()
            .join(input.conversation.to_string())
            .exists()
    );
    Ok(())
}

#[tokio::test]
async fn a_broken_stream_blocks_reattachment_until_the_stale_owner_is_closed() -> Result<()> {
    let fixture = Fixture::new().await?;
    let agent = fixture.agent();
    let target = fixture.target(AgentKind::Codex).await?;
    let broken = input("lose the stream")?;
    let cancel = CancellationToken::new();
    let end = agent
        .run_turn(&target, &broken, &mut Vec::new(), &cancel)
        .await;
    assert!(matches!(end, TurnEnd::Failed(error) if error.code == ChatErrorCode::ConnectionFailed));
    let prior_calls = fixture.calls()?;
    assert!(prior_calls.iter().any(|call| call["operation"] == "cancel"));
    assert_eq!(
        prior_calls.last().map(|call| &call["args"][1]),
        Some(&json!("close"))
    );

    let mut retry = input("read the fixture")?;
    retry.conversation = broken.conversation;
    let end = agent
        .run_turn(&target, &retry, &mut Vec::new(), &cancel)
        .await;
    assert_eq!(end, TurnEnd::Done(FinishReason::Stop));
    let calls = fixture.calls()?;
    let owner_command = &calls[prior_calls.len()];
    assert_eq!(
        owner_command["args"],
        json!(["sessions", "close", retry.conversation])
    );
    Ok(())
}

#[tokio::test]
async fn retry_seeds_history_if_model_setup_failed_before_the_first_prompt() -> Result<()> {
    let fixture = Fixture::new().await?;
    let agent = fixture.agent();
    let target = fixture.target(AgentKind::Codex).await?;
    let Target::Coding { agent_id, .. } = &target else {
        anyhow::bail!("expected coding target");
    };
    let store = &fixture.server.app.store;
    store
        .agents()
        .update(
            agent_id,
            AgentPatch {
                model_id: Edit::Set("unavailable-model".into()),
                ..AgentPatch::default()
            },
        )
        .await?;
    let input = input("read the fixture")?;
    let cancel = CancellationToken::new();
    let end = agent
        .run_turn(&target, &input, &mut Vec::new(), &cancel)
        .await;
    assert!(matches!(end, TurnEnd::Failed(_)));
    assert!(
        !fixture
            .calls()?
            .iter()
            .any(|call| call["operation"] == "prompt")
    );

    store
        .agents()
        .update(
            agent_id,
            AgentPatch {
                model_id: Edit::Set("first-model".into()),
                ..AgentPatch::default()
            },
        )
        .await?;
    let end = agent
        .run_turn(&target, &input, &mut Vec::new(), &cancel)
        .await;
    assert_eq!(end, TurnEnd::Done(FinishReason::Stop));
    let calls = fixture.calls()?;
    assert!(!calls.iter().any(|call| call["args"][1] == "close"));
    assert!(calls.iter().any(|call| {
        call["prompt"]
            .as_str()
            .is_some_and(|prompt| prompt.contains("earlier reply"))
    }));
    Ok(())
}

#[tokio::test]
async fn a_failed_incognito_close_retries_and_removes_the_temporary_home() -> Result<()> {
    let fixture = Fixture::new().await?;
    let agent = fixture.agent();
    let target = fixture.target(AgentKind::Codex).await?;
    let mut input = input("spawn a fixture owner and fail incognito close")?;
    input.ephemeral = true;
    let owner = FixtureOwner(
        fixture
            .server
            .state_dir()
            .join("fake adapter/incognito-owner.pid"),
    );
    let end = agent
        .run_turn(&target, &input, &mut Vec::new(), &CancellationToken::new())
        .await;
    assert_eq!(end, TurnEnd::Done(FinishReason::Stop));
    wait_for_owner_exit(&owner.pid()?).await?;
    tokio::time::timeout(Duration::from_secs(2), async {
        while std::fs::read_dir(fixture.session_dir())?.next().is_some() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Ok::<_, std::io::Error>(())
    })
    .await??;
    assert_eq!(
        fixture
            .calls()?
            .iter()
            .filter(|call| call["args"][1] == "close")
            .count(),
        2
    );
    Ok(())
}

#[tokio::test]
async fn incognito_seeds_history_and_cleans_its_session_and_attachments() -> Result<()> {
    let fixture = Fixture::new().await?;
    let agent = fixture.agent();
    let target = fixture.target(AgentKind::Codex).await?;
    let mut input = input("refuse this turn")?;
    input.ephemeral = true;
    input.attachments.push(Attachment {
        media_type: "text/plain".into(),
        data_url: "data:text/plain;base64,Zml4dHVyZQ==".into(),
    });
    let end = agent
        .run_turn(&target, &input, &mut Vec::new(), &CancellationToken::new())
        .await;
    assert_eq!(end, TurnEnd::Done(FinishReason::Other));
    let calls = fixture.calls()?;
    let ensure = &calls[0];
    let name = ensure["args"][3]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("no incognito name"))?;
    assert!(name.starts_with("incognito-"));
    assert!(
        calls
            .iter()
            .any(|call| call["args"] == json!(["sessions", "close", name]))
    );
    let text = calls
        .iter()
        .find_map(|call| call["prompt"].as_str())
        .ok_or_else(|| anyhow::anyhow!("no prompt"))?;
    assert!(text.contains("earlier reply") && text.contains("attachment-1.txt"));
    assert_eq!(std::fs::read_dir(fixture.session_dir())?.count(), 0);
    assert_eq!(
        std::fs::read_dir(fixture.runtime.state_dir.join("attachments"))?.count(),
        0
    );
    Ok(())
}

#[tokio::test]
async fn claude_authentication_required_becomes_an_auth_error_card() -> Result<()> {
    let fixture = Fixture::new().await?;
    let target = fixture.target(AgentKind::Claude).await?;
    let end = fixture
        .agent()
        .run_turn(
            &target,
            &input("hello")?,
            &mut Vec::new(),
            &CancellationToken::new(),
        )
        .await;
    assert!(
        matches!(end, TurnEnd::Failed(error) if error.code == ChatErrorCode::AuthFailed && error.message.contains("Sign in"))
    );
    Ok(())
}

#[tokio::test]
async fn the_probe_route_normalizes_codex_choices_and_keeps_failures_on_the_success_wire()
-> Result<()> {
    let mut fixture = Fixture::new().await?;
    fixture.server.app.agent = fixture.agent();
    fixture.server.router = browseros_server::http::router(fixture.server.app.clone());
    let probe = |body: Value| fixture.server.json(Method::POST, "/acpx/probe", &body);

    let result = fixture.server.send(probe(json!({"type":"codex"}))).await;
    assert_eq!(result.status(), StatusCode::OK);
    let body = body_json(result).await;
    assert_eq!(body["models"].as_array().map(Vec::len), Some(1));
    assert_eq!(body["models"][0]["id"], "fixture");
    assert_eq!(
        body["reasoning"],
        json!({"values":["low","high"], "defaultValue":"high"})
    );
    assert_eq!(body["protocolVersion"], 1);

    std::fs::write(
        fixture
            .server
            .state_dir()
            .join("fake adapter/probe-auth-required"),
        "",
    )?;
    let result = fixture.server.send(probe(json!({"type":"codex"}))).await;
    assert_eq!(result.status(), StatusCode::OK);
    let body = body_json(result).await;
    assert_eq!(body["models"], json!([]));
    assert_eq!(
        body["error"],
        json!({
            "code":"auth_failed", "acpErrorCode":-32000,
            "message":"Sign in using the Codex CLI, then reopen this dialog."
        })
    );

    let result = fixture.server.send(probe(json!({"type":"claude"}))).await;
    assert_eq!(result.status(), StatusCode::OK);
    assert_eq!(
        body_json(result).await,
        json!({
            "models":[], "reasoning":null, "supportsConfigOption":false, "agentInfo":null,
            "protocolVersion":0, "error":{
                "code":"acp_error", "acpErrorCode":-32000,
                "message":"The coding agent rejected the session/new request."
            },
        })
    );
    let result = fixture.server.send(probe(json!({"type":"custom"}))).await;
    assert_eq!(result.status(), StatusCode::BAD_REQUEST);
    assert!(body_json(result).await["error"].is_string());
    let result = fixture
        .server
        .send(probe(json!({"type":"codex","timeoutMs":0})))
        .await;
    assert_eq!(result.status(), StatusCode::BAD_REQUEST);
    Ok(())
}
