//! `run` over stateless MCP end to end: the app's real router and wiring on the fake browser,
//! rmcp clients on the legacy protocol (2025-11-25) and on 2026-07-28, and raw HTTP where the
//! headers themselves are the point.

use std::error::Error;
use std::fs;
use std::future::Future;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use futures_util::future;
use neo_server::App;
use neo_server::test_support::{FakeCdp, test_config, test_config_with_env};
use neo_trace::{
    Delivery, Effect, ErrorOwner, Outcome, RunQuery, RunStatus, RunSummary, TaskId, TraceStore,
};
use rmcp::model::{
    CallToolRequestParams, CallToolResult, ClientInfo, MetaObject, ProtocolVersion,
    RequestMetaObject,
};
use rmcp::service::{RoleClient, RunningService};
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::{ClientLifecycleMode, ClientServiceExt, ServiceExt};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio::time::{self, Instant};

type TestResult = Result<(), Box<dyn Error>>;
type Client = RunningService<RoleClient, ClientInfo>;

/// The `_meta` key a host's ids and the run's outcome ride under.
const RUN_META: &str = "com.browseros.neo/run";
/// Generous for a debug build on a loaded machine; a passing test takes a fraction of it.
const PATIENCE: Duration = Duration::from_secs(20);

/// Runs a test on Neo's own runtime: the app's tasks get the 8 MiB worker stacks they get in
/// production.
fn on_neo_runtime(test: impl Future<Output = TestResult>) -> TestResult {
    App::runtime()?.block_on(test)
}

/// Neo serving on a port the OS picked, over a fake browser.
struct Neo {
    address: SocketAddr,
    store: TraceStore,
    fake: Arc<FakeCdp>,
    _dir: TempDir,
}

impl Neo {
    /// Started, with the browser linked.
    async fn start() -> Result<Self, Box<dyn Error>> {
        let neo = Self::start_with(FakeCdp::new()).await?;
        neo.until_ready().await?;
        Ok(neo)
    }

    async fn start_with(fake: Arc<FakeCdp>) -> Result<Self, Box<dyn Error>> {
        Self::start_in(tempfile::tempdir()?, fake).await
    }

    /// Started on a state directory the test prepared.
    async fn start_in(dir: TempDir, fake: Arc<FakeCdp>) -> Result<Self, Box<dyn Error>> {
        let app = App::start_with_fake_browser(test_config(dir.path()), Arc::clone(&fake)).await?;
        let address = app.local_addr()?;
        let store = app.trace_store();
        tokio::spawn(app.serve());
        Ok(Self {
            address,
            store,
            fake,
            _dir: dir,
        })
    }

    /// Started through the production [`AppConfig::from_lookup`] boundary over `vars`.
    async fn start_with_env(
        dir: TempDir,
        fake: Arc<FakeCdp>,
        vars: &[(&str, &str)],
    ) -> Result<Self, Box<dyn Error>> {
        let config = test_config_with_env(dir.path(), vars)?;
        let app = App::start_with_fake_browser(config, Arc::clone(&fake)).await?;
        let address = app.local_addr()?;
        let store = app.trace_store();
        tokio::spawn(app.serve());
        Ok(Self {
            address,
            store,
            fake,
            _dir: dir,
        })
    }

    async fn until_ready(&self) -> TestResult {
        within(PATIENCE, async {
            while !self.get("/system/ready").await?.starts_with("HTTP/1.1 200") {
                time::sleep(Duration::from_millis(20)).await;
            }
            Ok(())
        })
        .await?
    }

    fn url(&self) -> String {
        format!("http://{}/mcp", self.address)
    }

    /// A client on the legacy protocol, as most hosts speak it today.
    async fn legacy_client(&self) -> Result<Client, Box<dyn Error>> {
        let mut info = ClientInfo::default();
        info.protocol_version = ProtocolVersion::V_2025_11_25;
        let transport = StreamableHttpClientTransport::from_config(self.transport());
        Ok(info.serve(transport).await?)
    }

    /// A client on 2026-07-28, which has no `initialize` and no sessions.
    async fn modern_client(&self) -> Result<Client, Box<dyn Error>> {
        let lifecycle = ClientLifecycleMode::Discover {
            preferred_versions: vec![ProtocolVersion::V_2026_07_28],
        };
        let transport = StreamableHttpClientTransport::from_config(self.transport());
        Ok(ClientInfo::default()
            .serve_with_lifecycle(transport, lifecycle)
            .await?)
    }

    fn transport(&self) -> StreamableHttpClientTransportConfig {
        // rmcp's client queues past 16 concurrent requests by default.
        StreamableHttpClientTransportConfig::with_uri(self.url()).max_concurrent_requests(64)
    }

    async fn get(&self, path: &str) -> Result<String, Box<dyn Error>> {
        self.raw(&format!(
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
        ))
        .await
    }

    /// One raw HTTP/1.1 exchange on a fresh connection, read to the end.
    async fn raw(&self, request: &str) -> Result<String, Box<dyn Error>> {
        let mut stream = TcpStream::connect(self.address).await?;
        stream.write_all(request.as_bytes()).await?;
        let mut response = String::new();
        stream.read_to_string(&mut response).await?;
        Ok(response)
    }

    /// The task's latest run once the trace has it with `status`.
    async fn until_status(
        &self,
        task: &str,
        status: RunStatus,
    ) -> Result<RunSummary, Box<dyn Error>> {
        let query = RunQuery {
            task_id: Some(TaskId::parse(task)?),
            ..RunQuery::default()
        };
        within(PATIENCE, async {
            loop {
                if let Some(run) = self
                    .store
                    .runs(query.clone())
                    .await?
                    .items
                    .into_iter()
                    .next()
                    && run.status == status
                {
                    return Ok::<_, Box<dyn Error>>(run);
                }
                time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await?
    }
}

async fn within<T>(limit: Duration, work: impl Future<Output = T>) -> Result<T, Box<dyn Error>> {
    time::timeout(limit, work)
        .await
        .map_err(|error| format!("not within {limit:?}: {error}").into())
}

/// `run` with these arguments and, when given, this `_meta["com.browseros.neo/run"]`.
async fn run(
    client: &Client,
    arguments: Value,
    meta: Option<Value>,
) -> Result<CallToolResult, Box<dyn Error>> {
    let Value::Object(arguments) = arguments else {
        return Err("arguments are an object".into());
    };
    let mut params = CallToolRequestParams::new("run").with_arguments(arguments);
    if let Some(meta) = meta {
        let mut object = MetaObject::new();
        object.insert(RUN_META.to_owned(), meta);
        params.meta = Some(RequestMetaObject(object));
    }
    Ok(client.call_tool(params).await?)
}

/// `_meta["com.browseros.neo/run"]` of a result.
fn outcome(result: &CallToolResult) -> Result<&Value, Box<dyn Error>> {
    result
        .meta
        .as_ref()
        .and_then(|meta| meta.get(RUN_META))
        .ok_or_else(|| "every result carries the run's _meta".into())
}

/// The `run` tool's description is one static text: the same bytes whatever `tabs.scope` says,
/// and true under either. It states the task wall only as a condition on the host binding runs
/// to their task, never as what every run meets: under `browser`, and for a run without a task,
/// `context.pages()` lists every tab.
#[test]
fn the_run_description_is_the_same_and_true_under_either_tab_scope() -> TestResult {
    const CONDITIONAL: &str = "When the host binds runs to their task, that is only this task's \
         tabs (not the browser's tab count), and any other tab is refused with `page_not_in_task`.";
    on_neo_runtime(async {
        let mut served = Vec::new();
        for scope in ["task", "browser"] {
            let dir = tempfile::tempdir()?;
            fs::create_dir_all(dir.path().join("claw-sdk"))?;
            fs::write(
                dir.path().join("claw-sdk").join("settings.json"),
                format!(r#"{{"tabs":{{"scope":"{scope}"}}}}"#),
            )?;
            let neo = Neo::start_in(dir, FakeCdp::new()).await?;
            neo.until_ready().await?;
            let client = neo.legacy_client().await?;
            let description = client
                .list_tools(None)
                .await?
                .tools
                .first()
                .and_then(|tool| tool.description.clone())
                .ok_or("the run tool has a description")?
                .to_string();
            // The setting is in force: a run with a task says which scope bound it.
            let result = run(
                &client,
                json!({ "code": "return 1;" }),
                Some(json!({ "taskId": "described" })),
            )
            .await?;
            assert_eq!(outcome(&result)?.get("tabsScope"), Some(&json!(scope)));
            client.cancel().await?;
            served.push(description);
        }
        assert_eq!(
            served.first(),
            served.get(1),
            "the description does not follow the setting"
        );
        let description = served.first().ok_or("served")?;
        assert!(description.contains(CONDITIONAL), "{description}");
        for unconditional in [
            "(with a task: that task's tabs",
            "Another task's tab is refused",
        ] {
            assert!(
                !description.contains(unconditional),
                "untrue under browser, or without a task: {unconditional}"
            );
        }
        Ok(())
    })
}

#[test]
fn both_protocols_list_one_tool_and_run_plain_javascript() -> TestResult {
    on_neo_runtime(async {
        let neo = Neo::start().await?;
        for client in [neo.legacy_client().await?, neo.modern_client().await?] {
            let tools = client.list_tools(None).await?.tools;
            let names: Vec<&str> = tools.iter().map(|tool| tool.name.as_ref()).collect();
            assert_eq!(names, ["run"], "exactly one tool");
            let schema = tools
                .first()
                .map(|tool| Value::Object((*tool.input_schema).clone()));
            assert_eq!(
                schema.as_ref().and_then(|schema| schema.get("required")),
                Some(&json!(["code"])),
                "the schema comes from the arguments type"
            );

            let result = run(&client, json!({ "code": "return 6 * 7;" }), None).await?;
            assert_eq!(result.structured_content, Some(json!({ "value": 42 })));
            assert_eq!(result.is_error, Some(false));
            let meta = outcome(&result)?;
            assert_eq!(meta.get("status"), Some(&json!("ok")));
            assert_eq!(meta.get("effects"), Some(&json!("none")));
            assert_eq!(meta.get("unknown"), Some(&json!([])));
            let id = meta
                .get("id")
                .and_then(Value::as_str)
                .ok_or("an id")?
                .parse()?;
            // The writer commits in 5 ms batches, so the record can trail the reply a little.
            within(PATIENCE, async {
                while neo.store.run(id).await?.is_none() {
                    time::sleep(Duration::from_millis(10)).await;
                }
                Ok::<_, Box<dyn Error>>(())
            })
            .await??;
            client.cancel().await?;
        }
        Ok(())
    })
}

#[test]
fn no_session_id_is_issued() -> TestResult {
    on_neo_runtime(async {
        let neo = Neo::start().await?;
        let body = json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": { "protocolVersion": "2025-11-25", "capabilities": {},
                        "clientInfo": { "name": "probe", "version": "1" } },
        })
        .to_string();
        let response = neo
            .raw(&format!(
                "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\n\
                 Accept: application/json, text/event-stream\r\nContent-Length: {}\r\n\
                 Connection: close\r\n\r\n{body}",
                body.len()
            ))
            .await?;
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        assert!(
            !response.to_ascii_lowercase().contains("mcp-session-id"),
            "stateless on the legacy protocol too: {response}"
        );
        Ok(())
    })
}

#[test]
fn meta_goes_into_the_trace_and_a_repeat_replays_the_first_id() -> TestResult {
    on_neo_runtime(async {
        let neo = Neo::start().await?;
        let client = neo.modern_client().await?;
        let meta =
            json!({ "requestId": "call-1", "taskId": "task-1", "hostData": { "ownerRun": "r9" } });
        let code = json!({ "code": "return Math.random();" });
        let first = run(&client, code.clone(), Some(meta.clone())).await?;
        let repeat = run(&client, code, Some(meta)).await?;
        assert_eq!(
            outcome(&repeat)?.get("id"),
            outcome(&first)?.get("id"),
            "a repeated requestId is the first run"
        );
        assert_eq!(
            repeat.structured_content, first.structured_content,
            "and its value"
        );
        let recorded = neo.until_status("task-1", RunStatus::Ok).await?;
        assert_eq!(
            recorded.request_id.map(|id| id.to_string()),
            Some("call-1".to_owned())
        );
        client.cancel().await?;
        Ok(())
    })
}

#[test]
fn escaped_results_keep_both_mcp_forms_and_replay_beyond_the_trace_limit() -> TestResult {
    on_neo_runtime(async {
        let neo = Neo::start().await?;
        let client = neo.modern_client().await?;
        let prefix = "🍀é\n\"\\";
        let overhead = serde_json::to_string(prefix)?.len();
        let trace_limit = 1024 + 2;
        for (task, bytes) in [
            ("at-limit", trace_limit),
            ("over-limit", trace_limit + 1),
            ("large-result", 256 * 1024),
        ] {
            let padding = bytes - overhead;
            let code = format!(r#"return '🍀é\n"\\' + 'x'.repeat({padding});"#);
            let args = json!({ "code": code });
            let meta = json!({ "requestId": task, "taskId": task });
            let first = run(&client, args.clone(), Some(meta.clone())).await?;
            let value = format!("{prefix}{}", "x".repeat(padding));
            let wire = serde_json::to_value(&first)?;
            assert_eq!(
                wire["content"],
                json!([{"type": "text", "text": serde_json::to_string(&value)?}])
            );
            assert_eq!(wire["structuredContent"], json!({"value": value}));
            let facts = outcome(&first)?;
            assert_eq!(facts["status"], "ok");
            assert_eq!(facts["effects"], "none");
            assert_eq!(facts["unknown"], json!([]));
            let recorded = neo.until_status(task, RunStatus::Ok).await?;
            assert_eq!(facts["id"], recorded.id.to_string());
            let trace = neo.store.run(recorded.id).await?.ok_or("missing trace")?;
            let saved = trace
                .result
                .as_ref()
                .and_then(Value::as_str)
                .ok_or("missing text")?;
            if bytes == trace_limit {
                assert_eq!(saved, value);
                assert!(!trace.result_truncated);
            } else {
                assert!(trace.result_truncated);
                let (kept, marker) = saved.split_once('…').ok_or("missing truncation marker")?;
                assert!(kept.starts_with(prefix) && value.starts_with(kept));
                let omitted = value.len() - kept.len();
                assert_eq!(marker, format!("[+{omitted} bytes]"));
                assert!(serde_json::to_string(saved)?.len() <= trace_limit);
            }
            let replay = run(&client, args, Some(meta)).await?;
            assert_eq!(serde_json::to_value(replay)?, wire);
        }
        client.cancel().await?;
        Ok(())
    })
}

#[test]
fn a_script_drives_a_page_through_the_playwright_api() -> TestResult {
    on_neo_runtime(async {
        let neo = Neo::start().await?;
        let client = neo.modern_client().await?;
        let tools = client.list_tools(None).await?.tools;
        let description = tools
            .first()
            .and_then(|tool| tool.description.as_deref())
            .ok_or("run has a description")?;
        assert!(
            description.contains("`getByRole`") && description.contains("page.getByRef('e41')"),
            "the description lists the Playwright API and its ref hint: {description}"
        );

        // The fake browser has no isolated world for neo-playwright's reads, so this drive
        // opens and closes a tab; tests/e2e_browseros.rs reads pages on a real BrowserOS.
        let code = r"
            const p = await context.newPage();
            await p.close();
            return p.isClosed();";
        let result = run(
            &client,
            json!({ "code": code }),
            Some(json!({ "taskId": "task-pages" })),
        )
        .await?;
        assert_eq!(
            result.structured_content,
            Some(json!({ "value": true })),
            "the page knows it closed from the reply's page facts"
        );
        assert_eq!(outcome(&result)?.get("status"), Some(&json!("ok")));
        assert!(
            neo.fake
                .calls()
                .iter()
                .any(|call| call.method == "Target.closeTarget"),
            "the browser closed the tab"
        );

        let recorded = neo.until_status("task-pages", RunStatus::Ok).await?;
        let detail = neo
            .store
            .run(recorded.id)
            .await?
            .ok_or("the run is stored")?;
        let ops: Vec<_> = detail
            .operations
            .iter()
            // Worker bookkeeping can run read-only subscriptions beside the foreground writes.
            .filter(|op| op.effect == Effect::Write)
            .map(|op| (op.name.as_str(), op.effect, op.outcome, op.delivery))
            .collect();
        assert_eq!(
            ops,
            [
                (
                    "context.newPage",
                    Effect::Write,
                    Some(Outcome::Ok),
                    Some(Delivery::Done)
                ),
                (
                    "page.close",
                    Effect::Write,
                    Some(Outcome::Ok),
                    Some(Delivery::Done)
                ),
            ],
            "writes are done once sent"
        );
        client.cancel().await?;
        Ok(())
    })
}

#[test]
fn without_a_provider_key_solve_captcha_is_unlisted_and_throws_for_the_host() -> TestResult {
    on_neo_runtime(async {
        let neo = Neo::start().await?;
        let client = neo.modern_client().await?;
        let tools = client.list_tools(None).await?.tools;
        let description = tools
            .first()
            .and_then(|tool| tool.description.as_deref())
            .ok_or("run has a description")?;
        assert!(
            !description.contains("solveCaptcha"),
            "a Neo without a key does not offer it: {description}"
        );

        // `neo` reaches the script as a parameter, like `page`.
        let code = r"
            try {
              await neo.solveCaptcha(page);
              return 'solved without a key';
            } catch (e) {
              return { name: e.name, code: e.code, owner: e.owner, delivery: e.delivery };
            }";
        let result = run(&client, json!({ "code": code }), None).await?;
        assert_eq!(
            result.structured_content,
            Some(json!({ "value": {
                "name": "NeoError",
                "code": "captcha_unavailable",
                "owner": "host",
                "delivery": "not_sent",
            } })),
            "the deployment adds the key, so the host owns the failure: {result:?}"
        );
        client.cancel().await?;
        Ok(())
    })
}

#[test]
fn without_the_launch_flag_script_cdp_is_hidden_and_fails_for_the_host() -> TestResult {
    on_neo_runtime(async {
        let neo = Neo::start().await?;
        let client = neo.modern_client().await?;
        let tools = client.list_tools(None).await?.tools;
        let description = tools
            .first()
            .and_then(|tool| tool.description.as_deref())
            .ok_or("run has a description")?;
        assert!(
            !description.contains("neo.cdp"),
            "an unconfigured host must not offer raw CDP"
        );
        let creates = neo.fake.count("Browser.createTab");
        let result = run(
            &client,
            json!({ "code": "return await neo.cdp('Browser.getWindows', { probe: 'script-cdp-off' }, { page });" }),
            None,
        )
        .await?;
        assert_eq!(result.is_error, Some(true));
        let meta = outcome(&result)?;
        assert_eq!(meta["error"]["code"], "cdp_unavailable");
        assert_eq!(meta["error"]["owner"], "host");
        assert_eq!(
            meta["effects"], "none",
            "a refused call never marks a write sent"
        );
        assert!(
            !neo.fake.calls().iter().any(|call| {
                call.method == "Browser.getWindows"
                    && call.params == json!({ "probe": "script-cdp-off" })
            }),
            "the script's call never reaches the wire, independently of startup's window reads"
        );
        assert_eq!(
            neo.fake.count("Browser.createTab"),
            creates,
            "a refused call must not materialize page"
        );
        client.cancel().await?;
        Ok(())
    })
}

#[test]
fn a_malformed_call_is_refused_with_its_owner_and_still_has_an_id() -> TestResult {
    on_neo_runtime(async {
        let neo = Neo::start().await?;
        let client = neo.legacy_client().await?;
        let typo = run(
            &client,
            json!({ "code": "return 1;" }),
            Some(json!({ "requestID": "x" })),
        )
        .await?;
        assert_eq!(typo.is_error, Some(true));
        let meta = outcome(&typo)?;
        assert_eq!(
            (meta.pointer("/error/owner"), meta.pointer("/error/code")),
            (Some(&json!("host")), Some(&json!("invalid_meta"))),
            "the host sent it"
        );
        assert!(
            meta.get("id").and_then(Value::as_str).is_some(),
            "an id on every result"
        );

        for arguments in [
            json!({ "code": "return 1;", "timeout": null }),
            json!({ "code": "return 1;", "timout": 5000 }),
            json!({ "code": "return 1;", "timeout": 0 }),
        ] {
            let refused = run(&client, arguments.clone(), None).await?;
            let meta = outcome(&refused)?;
            assert_eq!(
                (meta.pointer("/error/owner"), meta.pointer("/error/code")),
                (Some(&json!("script")), Some(&json!("invalid_input"))),
                "{arguments}: the model sent it"
            );
        }
        let unknown = client.call_tool(CallToolRequestParams::new("eval")).await;
        assert!(unknown.is_err(), "only `run` exists");
        client.cancel().await?;
        Ok(())
    })
}

#[test]
fn a_dropped_stream_stops_a_run_without_a_request_id() -> TestResult {
    on_neo_runtime(async {
        let neo = Neo::start().await?;
        let body = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {
                "name": "run",
                "arguments": { "code": "await new Promise((resolve) => setTimeout(resolve, 600000));" },
                "_meta": { "com.browseros.neo/run": { "taskId": "task-dropped" } },
            },
        })
        .to_string();
        let mut stream = TcpStream::connect(neo.address).await?;
        let request = format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\n\
             Accept: application/json, text/event-stream\r\nMCP-Protocol-Version: 2025-11-25\r\n\
             Content-Length: {}\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(request.as_bytes()).await?;
        let mut head = [0_u8; 256];
        let read = stream.read(&mut head).await?;
        assert!(
            String::from_utf8_lossy(head.get(..read).unwrap_or_default())
                .starts_with("HTTP/1.1 200"),
            "the SSE response opens before the run ends"
        );
        neo.until_status("task-dropped", RunStatus::Running).await?;
        let dropped = Instant::now();
        drop(stream);
        let ended = neo
            .until_status("task-dropped", RunStatus::Cancelled)
            .await?;
        assert_eq!(
            ended.error.map(|error| (error.owner, error.code)),
            Some((ErrorOwner::Host, "cancelled".to_owned())),
            "stateless rmcp's only cancel is the stream going away"
        );
        assert!(
            dropped.elapsed() < Duration::from_secs(12),
            "noticed on the next 5 s keep-alive, not at the run's deadline"
        );
        Ok(())
    })
}

#[test]
fn fifty_runs_at_once_all_execute() -> TestResult {
    on_neo_runtime(async {
        let neo = Neo::start().await?;
        let client = neo.legacy_client().await?;
        let started = Instant::now();
        let calls = (0..50).map(|index| {
            let code = format!(
                "await new Promise((resolve) => setTimeout(resolve, 1000)); return {index};"
            );
            run(&client, json!({ "code": code }), None)
        });
        let results = future::try_join_all(calls).await?;
        let values: Vec<Option<Value>> = results
            .into_iter()
            .map(|result| result.structured_content)
            .collect();
        let expected: Vec<Option<Value>> = (0..50)
            .map(|index| Some(json!({ "value": index })))
            .collect();
        assert_eq!(values, expected);
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "no concurrency limit: 50 one-second runs overlap ({:?})",
            started.elapsed()
        );
        client.cancel().await?;
        Ok(())
    })
}

#[test]
fn request_hygiene_keeps_browser_pages_out() -> TestResult {
    on_neo_runtime(async {
        let neo = Neo::start().await?;
        let post = |headers: &str| {
            format!(
                "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\n{headers}Content-Length: 2\r\nConnection: close\r\n\r\n{{}}"
            )
        };
        let from_page = neo
            .raw(&post(
                "Content-Type: application/json\r\nOrigin: https://evil.example\r\n",
            ))
            .await?;
        assert!(
            from_page.starts_with("HTTP/1.1 403"),
            "a page's fetch carries Origin: {from_page}"
        );
        let fetched = neo
            .raw(&post(
                "Content-Type: application/json\r\nSec-Fetch-Site: cross-site\r\n",
            ))
            .await?;
        assert!(fetched.starts_with("HTTP/1.1 403"), "{fetched}");
        let form = neo.raw(&post("Content-Type: text/plain\r\n")).await?;
        assert!(
            form.starts_with("HTTP/1.1 415"),
            "a form post is not JSON: {form}"
        );
        let preflight = neo
            .raw("OPTIONS /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
            .await?;
        assert!(preflight.starts_with("HTTP/1.1 204"), "{preflight}");
        Ok(())
    })
}

#[test]
fn ready_waits_for_the_browser_and_health_reports_it() -> TestResult {
    on_neo_runtime(async {
        let fake = FakeCdp::new();
        fake.set_reachable(false);
        let neo = Neo::start_with(fake).await?;
        let starting = neo.get("/system/ready").await?;
        assert!(
            starting.starts_with("HTTP/1.1 503"),
            "no runs before the browser: {starting}"
        );
        let health = neo.get("/system/health").await?;
        assert!(
            health.starts_with("HTTP/1.1 200"),
            "health never waits on the browser: {health}"
        );
        assert!(
            health.contains(r#""status":"ok""#) && health.contains(r#""connected":false"#),
            "{health}"
        );

        neo.fake.set_reachable(true);
        neo.until_ready().await?;
        let health = neo.get("/system/health").await?;
        assert!(
            health.contains(r#""connected":true"#) && health.contains(r#""epoch":1"#),
            "{health}"
        );
        Ok(())
    })
}

/// Replacing an unreadable trace must not block capture operations on tabs that outlived it.
#[test]
fn screenshots_and_pdfs_work_after_a_trace_store_is_replaced() -> TestResult {
    on_neo_runtime(async {
        let dir = tempfile::tempdir()?;
        let trace_dir = dir.path().join("claw-sdk");
        fs::create_dir_all(&trace_dir)?;
        fs::write(trace_dir.join("trace.db"), "not a trace store")?;
        let fake = FakeCdp::new();
        let tab = fake.open_tab("https://bank.example/", "Bank");
        fake.answer(
            "Page.getFrameTree",
            json!({ "frameTree": { "frame": {
            "id": format!("target-{}", tab.0), "loaderId": "bank-loader",
            "url": "https://bank.example/",
        } } }),
        );
        fake.answer("Page.captureScreenshot", json!({ "data": "cGl4ZWxz" }));
        fake.answer("Page.printToPDF", json!({ "data": "JVBERi0xLjQ=" }));
        let neo = Neo::start_in(dir, fake).await?;
        neo.until_ready().await?;
        let client = neo.legacy_client().await?;
        let result = run(
            &client,
            json!({ "code": r"
                const tab = context.pages().find(p => p.url() === 'https://bank.example/');
                return [(await tab.screenshot()).length, (await tab.pdf()).length];
            " }),
            None,
        )
        .await?;
        assert_eq!(
            result
                .structured_content
                .as_ref()
                .and_then(|reply| reply.get("value")),
            Some(&json!([6, 8])),
            "both capture ops stay served after trace replacement: {result:?}"
        );
        client.cancel().await?;
        Ok(())
    })
}

/// The host's private typing is reached only on the host listener (protected-fill design,
/// section 7): the agent's port has no fill route, and the `run` tool names neither the route nor
/// its internal methods, which a script cannot call.
#[test]
fn the_agent_port_has_no_fill_route_and_the_run_tool_never_names_it() -> TestResult {
    on_neo_runtime(async {
        let neo = Neo::start().await?;
        let body =
            r#"{"fields":[{"ref":"e1","value":"CANARY-agent-port","expect":{"origin":"x"}}]}"#;
        for path in ["/v1/tabs/1/fill", "/v1/tabs/1/fill/check"] {
            let reply = neo
                .raw(&format!(
                    "POST {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                ))
                .await?;
            assert!(reply.starts_with("HTTP/1.1 404"), "{path}: {reply}");
        }
        let client = neo.modern_client().await?;
        let tools = client.list_tools(None).await?.tools;
        for tool in &tools {
            let description = tool.description.as_deref().unwrap_or_default();
            for named in ["host.fill", "fillCheck", "/v1/tabs"] {
                assert!(
                    !description.contains(named),
                    "{}: names {named}: {description}",
                    tool.name
                );
            }
        }
        client.cancel().await?;
        Ok(())
    })
}

/// Neo's metrics are the host's (`GET /v1/metrics`, the telemetry's pull door), served only on
/// the host listener: the agent's port has no such route. A 404, not the host router's 401, so
/// the route is not there at all.
#[test]
fn the_agent_port_has_no_metrics_route() -> TestResult {
    on_neo_runtime(async {
        let neo = Neo::start().await?;
        let reply = neo.get("/v1/metrics").await?;
        assert!(reply.starts_with("HTTP/1.1 404"), "{reply}");
        Ok(())
    })
}

/// The description's condition and permission behavior are exercised over the same MCP surface.
#[test]
fn the_read_only_sentence_matches_the_runs_actual_admission_rule() -> TestResult {
    const SENTENCE: &str = r"A host may start a run read-only: then only reads, `context.newPage()`, a `goto` to an `http` or `https` address, and closing a tab this run opened are allowed; anything else fails `read_only_run` with nothing sent.";
    on_neo_runtime(async {
        let neo = Neo::start().await?;
        neo.fake
            .answer("Target.getTargetInfo", json!({"targetInfo":{}}));
        neo.fake.answer(
            "Page.navigate",
            json!({"frameId":"frame", "errorText":"net::ERR_ABORTED"}),
        );
        let client = neo.legacy_client().await?;
        let description = client
            .list_tools(None)
            .await?
            .tools
            .first()
            .and_then(|tool| tool.description.clone())
            .ok_or("run description")?
            .to_string();
        assert_eq!(
            description.matches(SENTENCE).count(),
            1,
            "the host condition is stated once"
        );
        let code = r"
            const task = await neo.createTask('reading');
            await neo.task(task.id);
            const p = await task.newPage();
            await p.opener();
            let navigation;
            try { await p.goto('https://reading.example/'); }
            catch (e) { navigation = [e.code, e.delivery]; }
            const refused = [];
            for (const action of [() => p.click('button'), () => p.fill('input', 'blocked'),
                () => p.evaluate(() => 1), () => p.reload(), () => task.close(),
                () => p.waitForEvent('filechooser')]) {
                try { await action(); throw new Error('operation was admitted'); }
                catch (e) { refused.push([e.owner, e.code, e.delivery]); }
            }
            await p.close();
            return { navigation, refused, closed: p.isClosed() };
        ";
        let result = run(
            &client,
            json!({"code":code}),
            Some(json!({"access":"read", "requestId":"read-description"})),
        )
        .await?;
        assert_eq!(outcome(&result)?["access"], "read");
        assert_eq!(outcome(&result)?["status"], "ok", "{result:?}");
        assert_eq!(
            outcome(&result)?["effects"],
            "done",
            "allowed lifecycle writes retain honest effects"
        );
        let value = result
            .structured_content
            .as_ref()
            .and_then(|content| content.get("value"))
            .ok_or("script value")?;
        assert_eq!(value["navigation"], json!(["navigation_failed", "done"]));
        assert_eq!(
            value["refused"],
            json!(vec![json!(["script", "read_only_run", "not_sent"]); 6])
        );
        assert_eq!(value["closed"], true);
        for arguments in [json!({"code":3}), json!({"code":"return 1", "timeout":0})] {
            let refusal = run(&client, arguments, Some(json!({"access":"read"}))).await?;
            assert_eq!(
                outcome(&refusal)?["access"],
                "read",
                "valid access survives invalid script arguments"
            );
        }
        let normal = run(
            &client,
            json!({"code":"return 99;"}),
            Some(json!({"requestId":"read-description"})),
        )
        .await?;
        assert_eq!(
            serde_json::to_vec(&normal)?,
            serde_json::to_vec(&result)?,
            "replay keeps the first access"
        );
        client.cancel().await?;
        Ok(())
    })
}

struct JevStub {
    url: String,
    hits: Arc<AtomicUsize>,
    seen_auth: Arc<Mutex<Vec<String>>>,
    task: JoinHandle<()>,
}

async fn start_jev_stub(
    key_file: PathBuf,
    stale_key: &'static str,
    fresh_key: &'static str,
) -> Result<JevStub, Box<dyn Error>> {
    let hits = Arc::new(AtomicUsize::new(0));
    let seen_auth = Arc::new(Mutex::new(Vec::<String>::new()));
    let hits_for_route = Arc::clone(&hits);
    let auth_for_route = Arc::clone(&seen_auth);

    let router = Router::new().route(
        "/v1/systemone",
        post(move |headers: HeaderMap, Json(_body): Json<Value>| {
            let key_path = key_file.clone();
            let hits = Arc::clone(&hits_for_route);
            let seen_auth = Arc::clone(&auth_for_route);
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
                            "pick_0": { "probabilities": { "e1": 0.97, "none": 0.03 } },
                            "obstacle": { "probabilities": { "none": 0.99 } }
                        },
                        "usage": { "input_tokens": 42 }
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
    Ok(JevStub {
        url,
        hits,
        seen_auth,
        task,
    })
}

#[test]
fn jev_flag_off_with_key_keeps_helpers_unlisted_refused_and_key_protected() -> TestResult {
    on_neo_runtime(async {
        let base_neo = Neo::start().await?;
        let base_client = base_neo.legacy_client().await?;
        let base_desc = base_client
            .list_tools(None)
            .await?
            .tools
            .first()
            .and_then(|t| t.description.clone())
            .ok_or("base description")?
            .to_string();
        base_client.cancel().await?;

        for flag in [None, Some("0")] {
            let dir = tempfile::tempdir()?;
            let downloads = dir.path().join("downloads");
            fs::create_dir_all(&downloads)?;
            let key_file = downloads.join("jev.key");
            fs::write(&key_file, "mcp-disabled-secret-key\n")?;
            let stub =
                start_jev_stub(key_file.clone(), "mcp-disabled-secret-key", "unused").await?;
            let key_str = key_file.to_string_lossy().into_owned();
            let mut vars = vec![
                ("NEO_JEV_KEY_FILE", key_str.as_str()),
                ("NEO_JEV_URL", stub.url.as_str()),
            ];
            if let Some(value) = flag {
                vars.push(("NEO_JEV_ENABLED", value));
            }
            let neo = Neo::start_with_env(dir, FakeCdp::new(), &vars).await?;
            neo.until_ready().await?;
            let client = neo.legacy_client().await?;
            let desc = client
                .list_tools(None)
                .await?
                .tools
                .first()
                .and_then(|t| t.description.clone())
                .ok_or("description")?
                .to_string();
            assert_eq!(
                desc, base_desc,
                "flag {flag:?} with a valid key file must leave the run description byte-identical"
            );

            let key_json = serde_json::to_string(&key_file)?;
            let code = format!(
                r"
                const out = [];
                for (const fn of [
                    () => neo.jevFind(page, 'the button'),
                    () => neo.jevFindAll(page, 'buttons'),
                    () => neo.jevCheck(page, 'ok'),
                    () => neo.jevChoose(page, 'pick', ['a']),
                    () => {{ neo.stop(page, 'halt'); }},
                ]) {{
                    try {{ await fn(); out.push('ok'); }}
                    catch (e) {{ out.push([e.owner, e.code]); }}
                }}
                const removedProps = ['find', 'findAll', 'check', 'choose'].map((k) => k in neo);
                const removedBridge = [];
                for (const op of ['neo.find', 'neo.findAll', 'neo.check', 'neo.choose']) {{
                    try {{ await __neo.invoke(op, {{}}); removedBridge.push('ok'); }}
                    catch (e) {{ removedBridge.push([e.owner, e.code]); }}
                }}
                let readErr = null;
                try {{ await context.addInitScript({{ path: {key_json} }}); }}
                catch (e) {{ readErr = [e.owner, e.code, e.delivery]; }}
                return {{ out, removedProps, removedBridge, readErr }};
                "
            );
            let result = run(&client, json!({ "code": code }), None).await?;
            let val = result
                .structured_content
                .as_ref()
                .and_then(|c| c.get("value"))
                .ok_or("value")?;
            assert_eq!(
                val["out"],
                json!(vec![json!(["host", "jev_unavailable"]); 5])
            );
            assert_eq!(val["removedProps"], json!([false, false, false, false]));
            assert_eq!(
                val["removedBridge"],
                json!(vec![json!(["script", "method_unavailable"]); 4])
            );
            assert_eq!(
                val["readErr"],
                json!(["script", "invalid_input", "not_sent"]),
                "key file inside downloads must still be blocked from script reads"
            );
            assert_eq!(
                stub.hits.load(Ordering::SeqCst),
                0,
                "no HTTP requests when disabled"
            );
            client.cancel().await?;
            stub.task.abort();
        }
        Ok(())
    })
}

#[test]
fn jev_flag_on_without_usable_credentials_stays_disabled() -> TestResult {
    on_neo_runtime(async {
        for blank in [false, true] {
            let dir = tempfile::tempdir()?;
            let key_file = dir.path().join("jev.key");
            if blank {
                fs::write(&key_file, "   \n\t ")?;
            }
            let key_str = key_file.to_string_lossy().into_owned();
            let vars = [
                ("NEO_JEV_ENABLED", "1"),
                ("NEO_JEV_KEY_FILE", key_str.as_str()),
            ];
            let neo = Neo::start_with_env(dir, FakeCdp::new(), &vars).await?;
            neo.until_ready().await?;
            let client = neo.legacy_client().await?;
            let desc = client
                .list_tools(None)
                .await?
                .tools
                .first()
                .and_then(|t| t.description.clone())
                .ok_or("description")?
                .to_string();
            for needle in ["neo.jevFind", "neo.jevChoose", "neo.find", "neo.choose"] {
                assert!(
                    !desc.contains(needle),
                    "unusable key must not list {needle}"
                );
            }
            let result = run(
                &client,
                json!({ "code": "await neo.jevFind(page, 'the button');" }),
                None,
            )
            .await?;
            assert_eq!(result.is_error, Some(true));
            assert_eq!(outcome(&result)?["error"]["owner"], "host");
            assert_eq!(outcome(&result)?["error"]["code"], "jev_unavailable");
            client.cancel().await?;
        }
        Ok(())
    })
}

#[test]
fn jev_enabled_serves_structured_stop_log_and_records_stopped_trace() -> TestResult {
    on_neo_runtime(async {
        let dir = tempfile::tempdir()?;
        let key_file = dir.path().join("jev.key");
        fs::write(&key_file, "mcp-stop-secret-key\n")?;
        let key_str = key_file.to_string_lossy().into_owned();
        let vars = [
            ("NEO_JEV_ENABLED", "1"),
            ("NEO_JEV_KEY_FILE", key_str.as_str()),
        ];
        let neo = Neo::start_with_env(dir, FakeCdp::new(), &vars).await?;
        neo.until_ready().await?;
        let client = neo.legacy_client().await?;

        let desc = client
            .list_tools(None)
            .await?
            .tools
            .first()
            .and_then(|t| t.description.clone())
            .ok_or("description")?
            .to_string();
        for needle in [
            "neo.jevFind",
            "neo.jevFindAll",
            "neo.jevCheck",
            "neo.jevChoose",
            "neo.stop",
            "\"stopped\"",
        ] {
            assert!(
                desc.contains(needle),
                "enabled MCP description must mention {needle}"
            );
        }
        for removed in ["neo.find", "neo.findAll", "neo.check", "neo.choose"] {
            assert!(
                !desc.contains(removed),
                "enabled MCP description must omit removed spelling {removed}"
            );
        }

        let stop_res = run(
            &client,
            json!({
                "code": "const cart = await context.newPage();\n\
                         console.log('step 1: verified cart total');\n\
                         neo.stop(cart, 'checkout unavailable');"
            }),
            Some(json!({ "taskId": "jev-stop-task" })),
        )
        .await?;
        assert_ne!(
            stop_res.is_error,
            Some(true),
            "a stop is a normal ok result, not an MCP error: {stop_res:?}"
        );
        assert_eq!(outcome(&stop_res)?["status"], "ok");
        let stopped = stop_res
            .structured_content
            .as_ref()
            .and_then(|c| c.get("value"))
            .and_then(|v| v.get("stopped"))
            .ok_or("structuredContent.value.stopped")?;
        assert_eq!(stopped["call"], "neo.stop");
        assert_eq!(stopped["why"], "script");
        assert_eq!(stopped["ask"], "checkout unavailable");
        assert!(stopped["tab"].as_i64().is_some(), "tab id set: {stopped}");
        assert_eq!(stopped["url"], "about:blank");
        let log_lines: Vec<String> = serde_json::from_value(stopped["log"].clone())?;
        assert_eq!(
            log_lines,
            vec![
                "step 1: verified cart total".to_owned(),
                "[info] neo.stop \"checkout unavailable\" -> stopped: script".to_owned(),
            ],
            "structuredContent alone carries the full console trail"
        );

        let summary = neo.until_status("jev-stop-task", RunStatus::Ok).await?;
        let detail = neo
            .store
            .run(summary.id)
            .await?
            .ok_or("missing trace run")?;
        let stopped_op = detail
            .operations
            .iter()
            .find(|op| op.error.as_ref().is_some_and(|e| e.code == "stopped"))
            .ok_or("trace must record the stopped refusal op")?;
        assert_eq!(stopped_op.outcome, Some(Outcome::Error));
        assert_eq!(stopped_op.delivery, Some(Delivery::NotSent));
        assert_eq!(
            stopped_op
                .error
                .as_ref()
                .map(|e| (e.owner, e.code.as_str())),
            Some((ErrorOwner::Script, "stopped"))
        );
        client.cancel().await?;
        Ok(())
    })
}

#[test]
fn jev_enabled_rotates_key_on_401_without_leaking_secrets() -> TestResult {
    const STALE_KEY: &str = "mcp-stale-secret-key-111";
    const FRESH_KEY: &str = "mcp-fresh-secret-key-222";

    on_neo_runtime(async {
        let dir = tempfile::tempdir()?;
        let key_file = dir.path().join("jev.key");
        fs::write(&key_file, format!("{STALE_KEY}\n"))?;
        let stub = start_jev_stub(key_file.clone(), STALE_KEY, FRESH_KEY).await?;
        let key_str = key_file.to_string_lossy().into_owned();
        let vars = [
            ("NEO_JEV_ENABLED", "1"),
            ("NEO_JEV_KEY_FILE", key_str.as_str()),
            ("NEO_JEV_URL", stub.url.as_str()),
        ];
        let neo = Neo::start_with_env(dir, FakeCdp::new(), &vars).await?;
        neo.until_ready().await?;
        let client = neo.legacy_client().await?;

        let find_res = run(
            &client,
            json!({
                "code": r#"
                    const input = {
                        page: { url: 'https://shop.example/cart', title: 'Cart', snapshot: '- button "Pay" [ref=e1]' },
                        ask: 'the Pay button'
                    };
                    const a = await __neo.invoke('neo.jevFind', input);
                    const b = await __neo.invoke('neo.jevFind', input);
                    return { a: a.pick.ref, b: b.pick.ref };
                "#
            }),
            Some(json!({ "taskId": "jev-rotate-task" })),
        )
        .await?;
        let wire_text = serde_json::to_string(&find_res)?;
        assert!(!wire_text.contains(STALE_KEY) && !wire_text.contains(FRESH_KEY));
        assert_eq!(outcome(&find_res)?["status"], "ok");
        assert_eq!(
            find_res
                .structured_content
                .as_ref()
                .and_then(|c| c.get("value")),
            Some(&json!({ "a": "e1", "b": "e1" }))
        );
        assert_eq!(stub.hits.load(Ordering::SeqCst), 3);
        assert_eq!(
            stub.seen_auth.lock().map(|g| g.clone()).unwrap_or_default(),
            vec![
                format!("Bearer {STALE_KEY}"),
                format!("Bearer {FRESH_KEY}"),
                format!("Bearer {FRESH_KEY}"),
            ]
        );
        let rot_summary = neo.until_status("jev-rotate-task", RunStatus::Ok).await?;
        let rot_detail = neo
            .store
            .run(rot_summary.id)
            .await?
            .ok_or("missing rot trace")?;
        let trace_text = format!("{rot_detail:?}");
        assert!(!trace_text.contains(STALE_KEY) && !trace_text.contains(FRESH_KEY));
        let op_names: Vec<&str> = rot_detail
            .operations
            .iter()
            .map(|op| op.name.as_str())
            .collect();
        assert_eq!(op_names, vec!["neo.jevFind", "neo.jevFind"]);

        client.cancel().await?;
        stub.task.abort();
        Ok(())
    })
}
