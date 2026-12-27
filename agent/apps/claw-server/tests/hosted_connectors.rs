//! Acceptance tests for proxy-only hosted connector relay mode in `claw-server`.
//!
//! Runs completely offline against local loopback stand-ins (`FakeGateway`, `FakeRelay`,
//! `FakeComposio`, `DesktopHarness`, and a local `BookingSite`) with synthetic `*@example.test`
//! accounts and zero live provider calls or secrets.

#[allow(dead_code)]
#[path = "support/desktop.rs"]
mod desktop;
#[path = "support/fake_composio.rs"]
mod fake_composio;
#[path = "support/fake_gateway.rs"]
mod fake_gateway;
#[path = "support/fake_relay.rs"]
mod fake_relay;

use axum::{
    Router,
    extract::{Path, State},
    http::StatusCode,
    response::{Html, IntoResponse},
    routing::{get, post},
};
use claw_api::models::{
    ConnectorAccountStatus, ConnectorConnectPolicy, ConnectorsCatalog, ConnectorsHostedState,
    ConnectorsOverview, ConnectorsSetupState,
};
use claw_server::{
    db::{
        Database,
        connectors::{AccountAccess, AccountRow, AccountRowState, ClaimWrite},
    },
    services::{
        billing::{Billing, Secret},
        connectors::{
            Access, AccountId, ActionHints, ActionSpec, COMPOSIO_CONSENT_HOST, COMPOSIO_FILE_HOST,
            COMPOSIO_PROVIDER_NAME, Call, Called, Composio, ConnectAsk, ConnectorError, Connectors,
            Deps, FakePersonTabs, MAX_REPLY_BYTES, NeedsAccountReason, OverviewFreshness, Provider,
            ProviderAccountId, ProviderError, RULES, Refusal, RejectKind, Search, Waits,
            composio_hosted_factory, default_hosted_provider_factory,
        },
        decisions::Decisions,
    },
};
use desktop::{BookingFixture, DesktopHarness, DesktopOptions, World, normal_window, profile, tab};
use fake_composio::{
    DEFAULT_KEY, DEFAULT_PROJECT, FakeAccount, FakeComposio, FakeFile, FakeTool, ScriptedReply,
};
use fake_gateway::{FakeGateway, KEY as LICENCE_KEY, signing_key};
use fake_relay::{DarkRelayMode, FakeRelay, RelayScript};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{net::TcpListener, task::JoinHandle};
use tokio_util::sync::CancellationToken;
use tracing_subscriber::fmt::MakeWriter;
use url::Url;

const COCKPIT_ORIGIN: &str = "chrome-extension://pjimfkbpehlcllblajnpfamdfjhhlgkc";
const COCKPIT_CONNECTORS_URL: &str =
    "chrome-extension://pjimfkbpehlcllblajnpfamdfjhhlgkc/newtab.html#/connectors";
const COCKPIT_TAB: i64 = 102;
const SHOWTIME: &str = "2026-12-27T19:00:00";

fn active_account(
    project_id: &str,
    user_id: &str,
    id: &str,
    toolkit: &str,
    email: &str,
) -> FakeAccount {
    FakeAccount {
        project_id: project_id.to_string(),
        user_id: user_id.to_string(),
        id: id.to_string(),
        toolkit_slug: toolkit.to_string(),
        alias: Some(format!("opaque_{id}")),
        status: "ACTIVE".to_string(),
        is_disabled: false,
        auth_config_disabled: false,
        display_name: Some(email.to_string()),
        planted_tokens: HashMap::new(),
        profile_email: Some(email.to_string()),
    }
}

fn gmail_fetch_spec() -> ActionSpec {
    ActionSpec {
        action: "GMAIL_FETCH_EMAILS".to_string(),
        connector: "gmail".to_string(),
        title: "Fetch emails".to_string(),
        summary: "Search and fetch Gmail messages.".to_string(),
        input_schema: json!({
            "type": "object",
            "properties": { "query": { "type": "string" } }
        }),
        hints: ActionHints {
            read_only: true,
            ..Default::default()
        },
    }
}

async fn start_ultrafast_billing(dir: &std::path::Path) -> anyhow::Result<(FakeGateway, Billing)> {
    let gateway = FakeGateway::start().await?;
    gateway.set_plan(Some(FakeGateway::active_plan()));
    let billing = Billing::open(
        Some(gateway.config()?),
        dir.to_path_buf(),
        CancellationToken::new(),
    )
    .await;
    billing
        .activate(Secret::new(LICENCE_KEY.to_string()), None)
        .await
        .map_err(|err| anyhow::anyhow!("activate failed: {err:?}"))?;
    // Ensure a subsequent licence refresh lands on a strictly newer millisecond timestamp.
    tokio::time::sleep(Duration::from_millis(5)).await;
    Ok((gateway, billing))
}

async fn derived_provider_user(billing: &Billing) -> anyhow::Result<String> {
    let bearer = billing
        .signed_licence()
        .await
        .ok_or_else(|| anyhow::anyhow!("missing signed licence"))?
        .bearer();
    let install_id = FakeRelay::install_id_from_bearer(&bearer)
        .ok_or_else(|| anyhow::anyhow!("missing installId in licence"))?;
    Ok(FakeRelay::provider_user_for_install(&install_id))
}

fn fast_waits() -> Waits {
    Waits {
        account_list_ttl: Duration::ZERO,
        overview_unreachable_cooldown: Duration::ZERO,
        authorize_poll_interval: Duration::from_millis(15),
        remove_retry_interval: Duration::from_millis(15),
        ..Waits::default()
    }
}

fn world_with_booking(origin: Option<&str>) -> World {
    let mut world = World::new(
        vec![profile("default", "Default", "Default", true)],
        vec![normal_window(10, "default", Some("Default"), true)],
        vec![
            tab(
                101,
                10,
                Some("default"),
                Some("Default"),
                "https://shop.example.test/",
            ),
            tab(
                COCKPIT_TAB,
                10,
                Some("default"),
                Some("Default"),
                COCKPIT_CONNECTORS_URL,
            ),
        ],
    );
    if let Some(origin) = origin {
        world.booking = Some(BookingFixture::new(origin));
    }
    world
}

fn api_url(harness: &DesktopHarness, path: &str) -> anyhow::Result<String> {
    let base = harness
        .base_url
        .strip_suffix("/mcp")
        .ok_or_else(|| anyhow::anyhow!("unexpected base_url {}", harness.base_url))?;
    Ok(format!("{base}{path}"))
}

async fn get_overview_http(
    harness: &DesktopHarness,
    cache_control: Option<&str>,
) -> anyhow::Result<ConnectorsOverview> {
    let mut req = harness
        .http
        .get(api_url(harness, "/api/v1/connectors")?)
        .header("sec-fetch-site", "none");
    if let Some(cc) = cache_control {
        req = req.header("cache-control", cc);
    }
    let resp = req.send().await?;
    anyhow::ensure!(
        resp.status().is_success(),
        "GET /api/v1/connectors failed: {}",
        resp.status()
    );
    Ok(resp.json().await?)
}

/// Presses "Try again" on the full app list: `no-cache` asks the provider every time.
async fn retry_catalog_http(harness: &DesktopHarness) -> anyhow::Result<ConnectorsCatalog> {
    let resp = harness
        .http
        .get(api_url(harness, "/api/v1/connectors/catalog")?)
        .header("sec-fetch-site", "none")
        .header("cache-control", "no-cache")
        .send()
        .await?;
    anyhow::ensure!(
        resp.status().is_success(),
        "GET /api/v1/connectors/catalog failed: {}",
        resp.status()
    );
    Ok(resp.json().await?)
}

fn app_ids(catalog: &ConnectorsCatalog) -> Vec<&str> {
    catalog.apps.iter().map(|app| app.id.as_str()).collect()
}

async fn mcp_run_description(harness: &DesktopHarness, session: &str) -> anyhow::Result<String> {
    let resp = harness
        .http
        .post(&harness.base_url)
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .header("mcp-session-id", session)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 99,
            "method": "tools/list",
            "params": {}
        }))
        .send()
        .await?;
    let status = resp.status();
    let text = resp.text().await?;
    anyhow::ensure!(status.is_success(), "tools/list failed: {status} {text}");
    let body = desktop::parse_mcp_body(&text)?;
    let tools = body["result"]["tools"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("tools missing: {body}"))?;
    let run_tool = tools
        .iter()
        .find(|t| t["name"] == "run")
        .ok_or_else(|| anyhow::anyhow!("run tool missing: {body}"))?;
    Ok(run_tool["description"]
        .as_str()
        .unwrap_or_default()
        .to_string())
}

#[derive(Clone, Default)]
struct LogBuffer(Arc<Mutex<Vec<u8>>>);

impl LogBuffer {
    fn text(&self) -> String {
        let bytes = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        String::from_utf8_lossy(&bytes).to_string()
    }
}

struct BufWriter(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for BufWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for LogBuffer {
    type Writer = BufWriter;

    fn make_writer(&'a self) -> Self::Writer {
        BufWriter(self.0.clone())
    }
}

// Local booking site backing the mixed browser + connector interruption proof.
struct BookingState {
    submits: AtomicUsize,
    orders: Mutex<HashMap<String, String>>,
}

struct BookingSite {
    origin: String,
    state: Arc<BookingState>,
    server: JoinHandle<()>,
}

impl BookingSite {
    async fn start() -> anyhow::Result<Self> {
        let state = Arc::new(BookingState {
            submits: AtomicUsize::new(0),
            orders: Mutex::new(HashMap::new()),
        });
        let router = Router::new()
            .route("/shows/42", get(show_page))
            .route("/shows/42/book", post(book_show))
            .route("/orders/{reference}", get(order_page))
            .with_state(state.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let origin = format!("http://{addr}");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        Ok(Self {
            origin,
            state,
            server,
        })
    }

    fn booking_url(&self) -> String {
        format!("{}/shows/42", self.origin)
    }

    fn order_url(&self, reference: &str) -> String {
        format!("{}/orders/{reference}", self.origin)
    }

    fn submits(&self) -> usize {
        self.state.submits.load(Ordering::SeqCst)
    }
}

impl Drop for BookingSite {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn show_page() -> Html<String> {
    Html(format!(
        r#"<!doctype html><html><body>
<h1>Movie Night — Show 42</h1>
<time data-testid="showtime" datetime="{SHOWTIME}">Dec 27, 19:00</time>
<form method="post" action="/shows/42/book"><button type="submit">Book</button></form>
</body></html>"#
    ))
}

async fn book_show(State(state): State<Arc<BookingState>>) -> Html<String> {
    let n = state.submits.fetch_add(1, Ordering::SeqCst) + 1;
    let reference = format!("TEST-{}", 41 + n);
    state
        .orders
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(reference.clone(), SHOWTIME.to_owned());
    Html(format!(
        r#"<!doctype html><html><body>
<h1>Booking Confirmed</h1>
<span data-testid="booking-ref">{reference}</span>
<time data-testid="showtime" datetime="{SHOWTIME}">Dec 27, 19:00</time>
<form method="post" action="/shows/42/book"><button type="submit">Book</button></form>
</body></html>"#
    ))
}

async fn order_page(
    Path(reference): Path<String>,
    State(state): State<Arc<BookingState>>,
) -> impl IntoResponse {
    let showtime = state
        .orders
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&reference)
        .cloned();
    match showtime {
        Some(starts) => (
            StatusCode::OK,
            Html(format!(
                r#"<!doctype html><html><body>
<h1>Order</h1>
<span data-testid="booking-ref">{reference}</span>
<time data-testid="showtime" datetime="{starts}">Dec 27, 19:00</time>
</body></html>"#
            )),
        ),
        None => (
            StatusCode::NOT_FOUND,
            Html("<!doctype html><html><body>Order not found</body></html>".to_owned()),
        ),
    }
}

fn add_mixed_flow_tools(fake: &FakeComposio) {
    fake.add_tool(FakeTool {
        slug: "GMAIL_GET_ATTACHMENT".to_string(),
        name: "Get Gmail attachment".to_string(),
        description: "Fetch an email attachment from Gmail.".to_string(),
        toolkit_slug: "gmail".to_string(),
        input_parameters: json!({
            "type": "object",
            "properties": {
                "message_id": { "type": "string" },
                "attachment_id": { "type": "string" },
                "file_name": { "type": "string" }
            },
            "required": ["message_id", "attachment_id"]
        }),
        tags: vec!["readOnlyHint".to_string()],
        search_has_full_schema: false,
    });
    fake.add_tool(FakeTool {
        slug: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
        name: "Create calendar event".to_string(),
        description: "Create an event on Google Calendar.".to_string(),
        toolkit_slug: "googlecalendar".to_string(),
        input_parameters: json!({
            "type": "object",
            "properties": {
                "summary": { "type": "string" },
                "start_datetime": { "type": "string" },
                "timezone": { "type": "string" },
                "event_duration_hour": { "type": "number" },
                "create_meeting_room": { "type": "boolean" },
                "send_updates": { "type": "string" }
            },
            "required": ["summary", "start_datetime"]
        }),
        tags: vec!["createHint".to_string()],
        search_has_full_schema: false,
    });
    fake.add_tool(FakeTool {
        slug: "GOOGLECALENDAR_EVENTS_LIST".to_string(),
        name: "List calendar events".to_string(),
        description: "List Google Calendar events.".to_string(),
        toolkit_slug: "googlecalendar".to_string(),
        input_parameters: json!({
            "type": "object",
            "properties": {
                "query": { "type": "string" }
            }
        }),
        tags: vec!["readOnlyHint".to_string()],
        search_has_full_schema: false,
    });
}

// =========================================================================
// 1. Proxy-only eligibility matrix: no personal or env key fallback, legacy files untouched
// =========================================================================

#[tokio::test]
async fn proxy_only_eligibility_matrix_ignores_legacy_files_with_no_fallback() -> anyhow::Result<()>
{
    let fake = FakeComposio::start().await?;
    let relay = FakeRelay::start(
        fake.base_url.clone(),
        DEFAULT_KEY,
        signing_key().verifying_key(),
    )
    .await?;

    let gateway = FakeGateway::start().await?;
    let hosted_factory = composio_hosted_factory(relay.config(fake.server_origin.clone())?);

    // Case A: No worker factory -> hosted: off, setup: not_set_up.
    {
        let dir = tempfile::tempdir()?;
        let db = Database::open(dir.path().join("no_worker.sqlite")).await?;
        let billing = Billing::open(
            Some(gateway.config()?),
            dir.path().to_path_buf(),
            CancellationToken::new(),
        )
        .await;
        let connectors = Connectors::new(Deps {
            db,
            tabs: Arc::new(FakePersonTabs::empty()),
            billing,
            rules: RULES,
            waits: fast_waits(),
            hosted_provider_factory: None,
            cancel: CancellationToken::new(),
            read_dirs: Deps::static_read_dirs(vec![dir.path().join("Downloads")]),
        });
        let ov = connectors.overview(None).await?;
        assert_eq!(ov.setup, ConnectorsSetupState::NotSetUp);
        assert_eq!(ov.hosted, ConnectorsHostedState::Off);
        assert_eq!(ov.provider_name, COMPOSIO_PROVIDER_NAME);
        assert!(!connectors.configured());
        assert!(serde_json::to_value(&ov)?.get("keySource").is_none());
        let cat = connectors.catalog().await;
        assert_eq!(cat.setup, ConnectorsSetupState::NotSetUp);
        assert_eq!(cat.connect, ConnectorConnectPolicy::Allowed);
        assert!(cat.apps.is_empty());
    }

    // Case B: Worker present, no billing -> hosted: off, setup: not_set_up.
    {
        let dir = tempfile::tempdir()?;
        let db = Database::open(dir.path().join("no_billing.sqlite")).await?;
        let connectors = Connectors::new(Deps {
            db,
            tabs: Arc::new(FakePersonTabs::empty()),
            billing: Billing::default(),
            rules: RULES,
            waits: fast_waits(),
            hosted_provider_factory: Some(hosted_factory.clone()),
            cancel: CancellationToken::new(),
            read_dirs: Deps::static_read_dirs(vec![dir.path().join("Downloads")]),
        });
        let ov = connectors.overview(None).await?;
        assert_eq!(ov.setup, ConnectorsSetupState::NotSetUp);
        assert_eq!(ov.hosted, ConnectorsHostedState::Off);
        assert!(!connectors.configured());
        let cat = connectors.catalog().await;
        assert_eq!(cat.setup, ConnectorsSetupState::NotSetUp);
        assert_eq!(cat.connect, ConnectorConnectPolicy::Allowed);
        assert!(cat.apps.is_empty());
    }

    // Case C: Free / ineligible computer (worker + billing, no Ultrafast plan) with a pre-existing
    // personal `connectors.json` on disk -> stays not_set_up / needs_plan, zero provider traffic,
    // no fallback, and the legacy `connectors.json` stays untouched on disk.
    {
        let dir = tempfile::tempdir()?;
        let legacy_file = dir.path().join("connectors.json");
        let legacy_bytes =
            br#"{"providerUserId":"usr_legacy_free","apiKey":"cmp_legacy_free_canary"}"#;
        std::fs::write(&legacy_file, legacy_bytes)?;

        let db = Database::open(dir.path().join("needs_plan.sqlite")).await?;
        let billing = Billing::open(
            Some(gateway.config()?),
            dir.path().to_path_buf(),
            CancellationToken::new(),
        )
        .await;
        let connectors = Connectors::new(Deps {
            db,
            tabs: Arc::new(FakePersonTabs::empty()),
            billing: billing.clone(),
            rules: RULES,
            waits: fast_waits(),
            hosted_provider_factory: Some(hosted_factory.clone()),
            cancel: CancellationToken::new(),
            read_dirs: Deps::static_read_dirs(vec![dir.path().join("Downloads")]),
        });

        let relay_before = relay.requests().len();
        let fake_before = fake.requests().len();
        let ov_free = connectors.overview(None).await?;
        assert_eq!(ov_free.setup, ConnectorsSetupState::NotSetUp);
        assert_eq!(ov_free.hosted, ConnectorsHostedState::NeedsPlan);
        assert!(!connectors.configured());
        let cat_free = connectors.catalog().await;
        assert_eq!(cat_free.setup, ConnectorsSetupState::NotSetUp);
        assert_eq!(cat_free.connect, ConnectorConnectPolicy::PlanRequired);
        assert!(cat_free.apps.is_empty());
        assert!(matches!(
            connectors
                .search(Search {
                    query: None,
                    connector: None,
                    limit: 5,
                })
                .await,
            Err(ConnectorError::Refused {
                kind: Refusal::NotConfigured,
                ..
            })
        ));
        assert_eq!(
            relay.requests().len(),
            relay_before,
            "free computer must make zero relay requests"
        );
        assert_eq!(
            fake.requests().len(),
            fake_before,
            "free computer must have zero direct-provider fallback"
        );
        assert_eq!(
            std::fs::read(&legacy_file)?,
            legacy_bytes,
            "legacy connectors.json must stay untouched on disk"
        );

        // Activating Ultrafast flips directly to hosted: on / setup: ready via the relay, still
        // leaving the legacy `connectors.json` untouched on disk.
        gateway.set_plan(Some(FakeGateway::active_plan()));
        billing
            .activate(Secret::new(LICENCE_KEY.to_string()), None)
            .await
            .map_err(|err| anyhow::anyhow!("{err:?}"))?;
        let ov_hosted = connectors.overview(None).await?;
        assert_eq!(ov_hosted.setup, ConnectorsSetupState::Ready);
        assert_eq!(ov_hosted.hosted, ConnectorsHostedState::On);
        assert_eq!(ov_hosted.provider_name, COMPOSIO_PROVIDER_NAME);
        assert!(connectors.configured());
        let cat_hosted = connectors.catalog().await;
        assert_eq!(cat_hosted.setup, ConnectorsSetupState::Ready);
        assert_eq!(cat_hosted.connect, ConnectorConnectPolicy::Allowed);
        assert!(
            relay.requests().len() > relay_before,
            "entitled computer must route through the hosted relay"
        );
        assert_eq!(
            std::fs::read(&legacy_file)?,
            legacy_bytes,
            "legacy connectors.json must remain untouched after activation"
        );
    }

    // Case D: Entitled computer with malformed OR unreadable (mode 000 on Unix) legacy
    // `connectors.json` ignores both without reading, modifying, or deleting them, and routes
    // strictly through the hosted relay.
    for (case_name, contents, make_unreadable) in [
        ("malformed", b"{".as_slice(), false),
        (
            "unreadable",
            br#"{"providerUserId":"usr_unreadable","apiKey":"cmp_unreadable_canary"}"#.as_slice(),
            true,
        ),
    ] {
        let dir = tempfile::tempdir()?;
        let legacy_file = dir.path().join("connectors.json");
        std::fs::write(&legacy_file, contents)?;
        #[cfg(unix)]
        if make_unreadable {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&legacy_file, std::fs::Permissions::from_mode(0o000))?;
        }

        let db = Database::open(dir.path().join("legacy_entitled.sqlite")).await?;
        let (_gw2, billing) = start_ultrafast_billing(dir.path()).await?;
        let connectors = Connectors::new(Deps {
            db,
            tabs: Arc::new(FakePersonTabs::empty()),
            billing,
            rules: RULES,
            waits: fast_waits(),
            hosted_provider_factory: Some(hosted_factory.clone()),
            cancel: CancellationToken::new(),
            read_dirs: Deps::static_read_dirs(vec![dir.path().join("Downloads")]),
        });
        let ov = connectors.overview(None).await?;
        assert_eq!(ov.setup, ConnectorsSetupState::Ready, "{case_name}");
        assert_eq!(ov.hosted, ConnectorsHostedState::On, "{case_name}");
        assert!(
            legacy_file.exists(),
            "{case_name}: file must not be deleted"
        );
        #[cfg(unix)]
        if make_unreadable {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&legacy_file)?.permissions().mode() & 0o777;
            assert_eq!(mode, 0o000, "permissions must remain untouched");
            std::fs::set_permissions(&legacy_file, std::fs::Permissions::from_mode(0o600))?;
        }
        assert_eq!(std::fs::read(&legacy_file)?, contents, "{case_name}");
    }

    relay.shutdown().await;
    fake.shutdown().await;
    Ok(())
}

// =========================================================================
// 2. Plan starting, ending, and returning flips all signals with no restart
// =========================================================================

#[tokio::test]
async fn hosted_plan_coming_and_going_flips_overview_and_run_description_without_restart()
-> anyhow::Result<()> {
    let fake = FakeComposio::start().await?;
    let relay = FakeRelay::start(
        fake.base_url.clone(),
        DEFAULT_KEY,
        signing_key().verifying_key(),
    )
    .await?;
    let gateway = FakeGateway::start().await?;
    let hosted_factory = composio_hosted_factory(relay.config(fake.server_origin.clone())?);

    let harness = DesktopHarness::start_configured(
        world_with_booking(None),
        false,
        DesktopOptions {
            decisions_url: Some(relay.worker_url.clone()),
            billing_config: Some(gateway.config()?),
            connectors: Some((hosted_factory, fast_waits(), RULES)),
            ..Default::default()
        },
    )
    .await?;
    let session = harness.connect("Hosted Plan Test").await?;
    let mut configured_rx = harness.state.connectors.watch_configured();

    // Removed personal-key setup endpoints return 404.
    let put_setup = harness
        .http
        .put(api_url(&harness, "/api/v1/connectors/setup")?)
        .header("origin", COCKPIT_ORIGIN)
        .json(&json!({ "key": "cmp_rejected_route_test" }))
        .send()
        .await?;
    assert_eq!(put_setup.status(), StatusCode::NOT_FOUND);
    let delete_setup = harness
        .http
        .delete(api_url(&harness, "/api/v1/connectors/setup")?)
        .header("origin", COCKPIT_ORIGIN)
        .send()
        .await?;
    assert_eq!(delete_setup.status(), StatusCode::NOT_FOUND);

    // Initially no plan: not_set_up / needs_plan, no keySource, and run description hides connector methods.
    assert!(!harness.state.connectors.configured());
    let raw0: Value = harness
        .http
        .get(api_url(&harness, "/api/v1/connectors")?)
        .header("sec-fetch-site", "none")
        .send()
        .await?
        .json()
        .await?;
    assert!(
        raw0.get("keySource").is_none(),
        "keySource must be omitted: {raw0}"
    );
    let ov0: ConnectorsOverview = serde_json::from_value(raw0)?;
    assert_eq!(ov0.setup, ConnectorsSetupState::NotSetUp);
    assert_eq!(ov0.hosted, ConnectorsHostedState::NeedsPlan);
    let desc0 = mcp_run_description(&harness, &session).await?;
    assert!(!desc0.contains("neo.searchConnectors"));
    assert!(!desc0.contains("neo.callConnector"));
    assert!(!desc0.contains("neo.connectAccount"));

    // Plan activates: flips ON with no restart!
    gateway.set_plan(Some(FakeGateway::active_plan()));
    harness
        .state
        .billing
        .activate(Secret::new(LICENCE_KEY.to_string()), None)
        .await
        .map_err(|err| anyhow::anyhow!("{err:?}"))?;
    tokio::time::timeout(Duration::from_secs(2), configured_rx.wait_for(|val| *val)).await??;
    assert!(harness.state.connectors.configured());
    let ov1 = get_overview_http(&harness, Some("no-cache")).await?;
    assert_eq!(ov1.setup, ConnectorsSetupState::Ready);
    assert_eq!(ov1.hosted, ConnectorsHostedState::On);
    let desc1 = mcp_run_description(&harness, &session).await?;
    assert!(desc1.contains("neo.searchConnectors"));
    assert!(desc1.contains("neo.callConnector"));
    assert!(desc1.contains("neo.connectAccount"));

    // Plan ends: push watcher flips OFF with no manual sync and no restart.
    tokio::time::sleep(Duration::from_millis(5)).await;
    gateway.set_plan(None);
    let _ = harness.state.billing.scheduled_refresh().await;
    tokio::time::timeout(Duration::from_secs(2), configured_rx.wait_for(|val| !*val)).await??;
    assert!(!harness.state.connectors.configured());
    let ov2 = get_overview_http(&harness, Some("no-cache")).await?;
    assert_eq!(ov2.setup, ConnectorsSetupState::NotSetUp);
    assert_eq!(ov2.hosted, ConnectorsHostedState::NeedsPlan);
    let desc2 = mcp_run_description(&harness, &session).await?;
    assert!(!desc2.contains("neo.searchConnectors"));
    assert!(!desc2.contains("neo.callConnector"));
    assert!(!desc2.contains("neo.connectAccount"));

    // Plan returns: push watcher flips back ON with no manual sync and no restart.
    tokio::time::sleep(Duration::from_millis(5)).await;
    gateway.set_plan(Some(FakeGateway::active_plan()));
    let _ = harness.state.billing.scheduled_refresh().await;
    tokio::time::timeout(Duration::from_secs(2), configured_rx.wait_for(|val| *val)).await??;
    assert!(harness.state.connectors.configured());
    let ov3 = get_overview_http(&harness, Some("no-cache")).await?;
    assert_eq!(ov3.setup, ConnectorsSetupState::Ready);
    assert_eq!(ov3.hosted, ConnectorsHostedState::On);
    let desc3 = mcp_run_description(&harness, &session).await?;
    assert!(desc3.contains("neo.searchConnectors"));
    assert!(desc3.contains("neo.callConnector"));
    assert!(desc3.contains("neo.connectAccount"));

    harness.shutdown().await;
    relay.shutdown().await;
    fake.shutdown().await;
    Ok(())
}

// =========================================================================
// 3. Relay wire contract & credential-free direct file downloads
// =========================================================================

#[tokio::test]
async fn relay_sends_bearer_without_api_key_and_file_downloads_omit_authorization()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let fake = FakeComposio::start().await?;
    let relay = FakeRelay::start(
        fake.base_url.clone(),
        DEFAULT_KEY,
        signing_key().verifying_key(),
    )
    .await?;
    let (_gw, billing) = start_ultrafast_billing(dir.path()).await?;
    let expected_bearer = billing
        .signed_licence()
        .await
        .ok_or_else(|| anyhow::anyhow!("missing licence"))?
        .bearer();
    let provider_user = derived_provider_user(&billing).await?;

    let acc_id = ProviderAccountId::new("ca_hosted_wire_1");
    fake.add_account(active_account(
        DEFAULT_PROJECT,
        &provider_user,
        acc_id.as_str(),
        "gmail",
        "work@example.test",
    ));
    let expected_bytes = b"%PDF-1.4 hosted-direct-file-download".to_vec();
    fake.register_file(
        "/projects/pr_hosted/ticket.pdf",
        FakeFile::Bytes {
            content_type: "application/pdf",
            bytes: expected_bytes.clone(),
        },
    );

    let adapter = Composio::new_hosted(relay.config(fake.server_origin.clone())?, billing)?;
    let _ = adapter.catalog(None).await?;
    let _ = adapter.search("email", Some("gmail"), 2).await?;
    let _ = adapter.search("find invoice mail", None, 2).await?;
    let spec = adapter
        .action("GMAIL_FETCH_EMAILS")
        .await?
        .ok_or_else(|| anyhow::anyhow!("expected GMAIL_FETCH_EMAILS"))?;
    let accounts = adapter.accounts().await?;
    assert_eq!(accounts.len(), 1);
    adapter.prepare(std::slice::from_ref(&acc_id)).await?;
    let run_out = adapter.run(&acc_id, &spec, &json!({})).await?;
    assert_eq!(run_out.as_value()["ok"], json!(true));
    let link = adapter.link("gmail", "opaque-hosted-alias").await?;
    adapter.delete(&link.pending_account_id).await?;

    let relay_reqs = relay.requests();
    assert!(
        relay_reqs.len() >= 9,
        "expected all API operations through relay, got {}",
        relay_reqs.len()
    );
    let expected_auth = format!("Bearer {expected_bearer}");
    for req in &relay_reqs {
        assert!(
            req.path.starts_with("/v1/connectors/"),
            "relay path must start with /v1/connectors/: {}",
            req.path
        );
        assert_eq!(
            req.authorization.as_deref(),
            Some(expected_auth.as_str()),
            "every relay request must carry the signed licence bearer: {req:?}"
        );
        assert!(
            req.api_key.is_none(),
            "relay request must never send x-api-key: {req:?}"
        );
    }

    // File download goes straight to the file host (never through the relay) with NO Authorization.
    let relay_count_before = relay.requests().len();
    let file_url = fake.allowed_file_url("/projects/pr_hosted/ticket.pdf")?;
    let downloaded = adapter.fetch_file(&file_url, 1024).await?;
    assert_eq!(downloaded, expected_bytes);
    assert_eq!(
        relay.requests().len(),
        relay_count_before,
        "file downloads must bypass the relay"
    );
    let file_reqs: Vec<_> = fake
        .requests()
        .into_iter()
        .filter(|r| r.path == "/projects/pr_hosted/ticket.pdf")
        .collect();
    assert_eq!(file_reqs.len(), 1);
    assert!(
        file_reqs[0].authorization.is_none(),
        "file host request must carry no Authorization header"
    );
    assert!(
        file_reqs[0].api_key.is_none(),
        "file host request must carry no x-api-key header"
    );

    relay.shutdown().await;
    fake.shutdown().await;
    Ok(())
}

// =========================================================================
// 4. Adapter contract & error matrix pass in relay form with matching provider traffic
// =========================================================================

#[tokio::test]
async fn adapter_suite_passes_in_relay_form_with_same_provider_requests_and_results()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let fake = FakeComposio::start().await?;
    let relay = FakeRelay::start(
        fake.base_url.clone(),
        DEFAULT_KEY,
        signing_key().verifying_key(),
    )
    .await?;
    let (_gw, billing) = start_ultrafast_billing(dir.path()).await?;
    let provider_user = derived_provider_user(&billing).await?;

    let active_id = ProviderAccountId::new("ca_relay_active");
    let unprepared_id = ProviderAccountId::new("ca_relay_unprepared");
    let disabled_id = ProviderAccountId::new("ca_relay_disabled");

    let mut active = active_account(
        DEFAULT_PROJECT,
        &provider_user,
        active_id.as_str(),
        "gmail",
        "work@example.test",
    );
    active.planted_tokens.insert(
        "access_token".to_string(),
        "ya29.planted-relay-canary".to_string(),
    );
    fake.add_account(active);
    fake.add_account(active_account(
        DEFAULT_PROJECT,
        &provider_user,
        unprepared_id.as_str(),
        "gmail",
        "personal@example.test",
    ));
    let mut disabled = active_account(
        DEFAULT_PROJECT,
        &provider_user,
        disabled_id.as_str(),
        "gmail",
        "disabled@example.test",
    );
    disabled.is_disabled = true;
    fake.add_account(disabled);
    // Foreign user's account must never be visible.
    fake.add_account(active_account(
        DEFAULT_PROJECT,
        "neo-test-other-user",
        "ca_foreign_user",
        "gmail",
        "other@example.test",
    ));
    fake.set_accounts_page_size(2);

    let file_bytes = b"%PDF-1.4 relay-contract-bytes".to_vec();
    fake.register_file(
        "/projects/pr_relay/contract.pdf",
        FakeFile::Bytes {
            content_type: "application/pdf",
            bytes: file_bytes.clone(),
        },
    );

    let mut cfg = relay.config(fake.server_origin.clone())?;
    cfg.run_timeout = Duration::from_millis(150);
    let adapter = Composio::new_hosted(cfg, billing)?;

    // Catalog excludes unmanaged apps and supports search.
    let catalog = adapter.catalog(None).await?;
    assert!(catalog.iter().any(|c| c.id == "gmail"));
    assert!(!catalog.iter().any(|c| c.id == "custom_unmanaged"));
    assert!(
        adapter
            .catalog(Some("gmail"))
            .await?
            .iter()
            .any(|c| c.id == "gmail")
    );

    // Paginated accounts list returns only this install's derived user, drops tokens, marks disabled.
    let accounts = adapter.accounts().await?;
    assert_eq!(accounts.len(), 3);
    assert!(!accounts.iter().any(|a| a.id.as_str() == "ca_foreign_user"));
    assert!(
        !format!("{accounts:?}").contains("planted-relay-canary"),
        "tokens must never reach adapter memory"
    );
    assert!(
        accounts
            .iter()
            .find(|a| a.id == disabled_id)
            .is_some_and(|a| a.disabled && !a.is_usable())
    );

    // Search + batch hydration + toolkit filter, including filtering COMPOSIO_ meta slugs before
    // hitting the relay's strict `GET /tools?tool_slugs=...` validator.
    relay.script(
        "POST /tool_router/session/*/search",
        RelayScript::Relayed {
            status: StatusCode::OK,
            body: json!({
                "success": true,
                "results": [{
                    "primary_tool_slugs": ["GMAIL_FETCH_EMAILS"],
                    "related_tool_slugs": ["COMPOSIO_SEARCH_TOOLS"]
                }]
            }),
        },
    );
    let mixed_search = adapter.search("email messages", None, 2).await?;
    assert_eq!(mixed_search.len(), 1);
    assert_eq!(mixed_search[0].action, "GMAIL_FETCH_EMAILS");
    let cross_app = adapter.search("email messages", None, 2).await?;
    assert!(!cross_app.is_empty());
    assert!(cross_app.iter().all(|s| s.input_schema.is_object()));
    let toolkit_only = adapter.search("email", Some("gmail"), 2).await?;
    assert!(!toolkit_only.is_empty());

    // Action lookup: known and unknown (relayed 404 -> Ok(None)).
    let spec = adapter
        .action("GMAIL_FETCH_EMAILS")
        .await?
        .ok_or_else(|| anyhow::anyhow!("missing GMAIL_FETCH_EMAILS"))?;
    assert!(
        adapter
            .action("DEFINITELY_UNKNOWN_ACTION_999")
            .await?
            .is_none()
    );

    // Prepare pins exact usable set and repeats as a no-op.
    adapter.prepare(std::slice::from_ref(&active_id)).await?;
    let patches_before = fake.session_patch_count();
    adapter.prepare(std::slice::from_ref(&active_id)).await?;
    assert_eq!(fake.session_patch_count(), patches_before);

    // Verify hardened session body arrived at FakeComposio.
    let create_req = fake
        .requests()
        .into_iter()
        .find(|r| r.method == "POST" && r.path == "/api/v3.1/tool_router/session")
        .ok_or_else(|| anyhow::anyhow!("missing session create at FakeComposio"))?;
    let create_body = create_req
        .json_body()
        .ok_or_else(|| anyhow::anyhow!("invalid JSON"))?;
    assert_eq!(create_body["user_id"], json!(provider_user));
    assert_eq!(create_body["instant"], json!(false));
    assert_eq!(create_body["manage_connections"]["enable"], json!(false));
    assert_eq!(create_body["workbench"]["enable"], json!(false));
    assert_eq!(create_body["proxy_execute"]["enable"], json!(false));
    assert_eq!(create_body["execute"]["enable_multi_execute"], json!(false));
    assert_eq!(
        create_body["multi_account"]["require_explicit_selection"],
        json!(true)
    );

    // Pinned run succeeds; unpinned and instant_account are refused before running.
    let ok = adapter.run(&active_id, &spec, &json!({})).await?;
    assert_eq!(ok.as_value()["ok"], json!(true));
    assert!(matches!(
        adapter.run(&unprepared_id, &spec, &json!({})).await,
        Err(ProviderError::RefusedBeforeRun { .. })
    ));
    assert!(matches!(
        adapter
            .run(
                &ProviderAccountId::new("instant_account"),
                &spec,
                &json!({})
            )
            .await,
        Err(ProviderError::RefusedBeforeRun {
            kind: RejectKind::BadInput,
            ..
        })
    ));

    // Relayed provider error matrix (400/402/403/404/410/413/422/429 + 200 failed/blocked + 500 + DropMidBody + timeout + >1MB).
    for &(status, expected_kind) in &[
        (StatusCode::BAD_REQUEST, RejectKind::BadInput),
        (StatusCode::PAYMENT_REQUIRED, RejectKind::UsageLimit),
        (StatusCode::FORBIDDEN, RejectKind::Permission),
        (StatusCode::NOT_FOUND, RejectKind::NotFound),
        (StatusCode::GONE, RejectKind::Retired),
        (StatusCode::PAYLOAD_TOO_LARGE, RejectKind::TooLarge),
        (StatusCode::UNPROCESSABLE_ENTITY, RejectKind::AccountState),
        (StatusCode::TOO_MANY_REQUESTS, RejectKind::RateLimit),
    ] {
        let before = fake.execute_count();
        fake.script_execute(ScriptedReply::Json {
            status,
            body: json!({
                "error": { "message": format!("relayed {}", status.as_u16()), "slug": "ProviderRefusal" }
            }),
        });
        let res = adapter.run(&active_id, &spec, &json!({})).await;
        assert!(
            matches!(res, Err(ProviderError::RefusedBeforeRun { kind, .. }) if kind == expected_kind),
            "HTTP {} expected {expected_kind:?}, got {res:?}",
            status.as_u16()
        );
        assert_eq!(fake.execute_count(), before + 1);
    }

    for unclear_reply in [
        ScriptedReply::Json {
            status: StatusCode::OK,
            body: json!({ "result_type": "failed", "error": "upstream failed" }),
        },
        ScriptedReply::Json {
            status: StatusCode::OK,
            body: json!({ "result_type": "completed", "data": { "successful": false, "error": "in-band" } }),
        },
        ScriptedReply::Json {
            status: StatusCode::OK,
            body: json!({ "result_type": "blocked", "message": "blocked" }),
        },
        ScriptedReply::Json {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            body: json!({ "error": "boom" }),
        },
        ScriptedReply::DropMidBody,
        ScriptedReply::Delay {
            duration: Duration::from_millis(300),
            then: Box::new(ScriptedReply::Json {
                status: StatusCode::OK,
                body: json!({ "result_type": "completed", "data": { "ok": true } }),
            }),
        },
    ] {
        let before = fake.execute_count();
        fake.script_execute(unclear_reply);
        let res = adapter.run(&active_id, &spec, &json!({})).await;
        assert!(
            matches!(res, Err(ProviderError::Unclear(_))),
            "expected Unclear, got {res:?}"
        );
        assert_eq!(fake.execute_count(), before + 1);
    }

    // 1 MB cap enforced in relay form.
    fake.script_execute(ScriptedReply::Json {
        status: StatusCode::OK,
        body: json!({
            "result_type": "completed",
            "data": { "blob": "x".repeat(MAX_REPLY_BYTES + 2048) }
        }),
    });
    assert!(matches!(
        adapter.run(&active_id, &spec, &json!({})).await,
        Err(ProviderError::ReplyTooLarge { .. })
    ));

    // Unpinned link session, no-managed-auth refusal, and delete.
    let link = adapter.link("gmail", "opaque-link-relay").await?;
    assert_eq!(link.redirect_url.host_str(), Some(COMPOSIO_CONSENT_HOST));
    assert!(matches!(
        adapter.link("custom_unmanaged", "opaque-unmanaged").await,
        Err(ProviderError::RefusedBeforeRun {
            kind: RejectKind::NoManagedAuth,
            ..
        })
    ));
    adapter.delete(&link.pending_account_id).await?;

    // File download allow-list enforcement in relay form.
    let allowed_url = fake.allowed_file_url("/projects/pr_relay/contract.pdf")?;
    assert_eq!(adapter.fetch_file(&allowed_url, 1024).await?, file_bytes);
    assert!(matches!(
        adapter
            .fetch_file(&Url::parse("https://evil.example.test/a.pdf")?, 1024)
            .await,
        Err(ProviderError::RefusedBeforeRun {
            kind: RejectKind::Permission,
            ..
        })
    ));
    assert!(matches!(
        adapter
            .fetch_file(
                &Url::parse(&format!("http://{COMPOSIO_FILE_HOST}/a.pdf"))?,
                1024
            )
            .await,
        Err(ProviderError::RefusedBeforeRun {
            kind: RejectKind::Permission,
            ..
        })
    ));

    assert_eq!(fake.direct_execute_count(), 0);
    relay.shutdown().await;
    fake.shutdown().await;
    Ok(())
}

// =========================================================================
// 5. Relay 401: one refresh + one retry (read & change); second 401 refuses before run
// =========================================================================

#[tokio::test]
async fn relay_401_refreshes_once_for_read_and_change_and_second_401_refuses_before_run()
-> anyhow::Result<()> {
    let fake = FakeComposio::start().await?;
    add_mixed_flow_tools(&fake);
    let relay = FakeRelay::start(
        fake.base_url.clone(),
        DEFAULT_KEY,
        signing_key().verifying_key(),
    )
    .await?;

    // A. Read path: stale bearer -> 1 refresh -> 1 retry -> succeeds.
    {
        let dir = tempfile::tempdir()?;
        let (gateway, billing) = start_ultrafast_billing(dir.path()).await?;
        let provider_user = derived_provider_user(&billing).await?;
        let acc_id = ProviderAccountId::new("ca_401_read");
        fake.add_account(active_account(
            DEFAULT_PROJECT,
            &provider_user,
            acc_id.as_str(),
            "gmail",
            "read@example.test",
        ));

        let stale_bearer = billing
            .signed_licence()
            .await
            .ok_or_else(|| anyhow::anyhow!("missing licence"))?
            .bearer();
        relay.reject_bearer(stale_bearer.clone());
        let refreshes_before = gateway.count("POST", "/v1/licence/refresh");
        let fake_accounts_before = fake.accounts_count();

        let adapter = Composio::new_hosted(relay.config(fake.server_origin.clone())?, billing)?;
        let accounts = adapter.accounts().await?;
        assert_eq!(accounts.len(), 1);
        assert_eq!(
            gateway.count("POST", "/v1/licence/refresh"),
            refreshes_before + 1,
            "401 on read must refresh the licence once"
        );
        assert_eq!(
            fake.accounts_count(),
            fake_accounts_before + 1,
            "provider stand-in must see the read exactly once"
        );
    }

    // B. Change path: stale bearer on execute -> 1 refresh -> 1 retry -> provider sees change ONCE!
    {
        let dir = tempfile::tempdir()?;
        let db = Database::open(dir.path().join("401_change.sqlite")).await?;
        let (gateway, billing) = start_ultrafast_billing(dir.path()).await?;
        let provider_user = derived_provider_user(&billing).await?;
        let provider_acc = ProviderAccountId::new("ca_401_change");
        fake.add_account(active_account(
            DEFAULT_PROJECT,
            &provider_user,
            provider_acc.as_str(),
            "googlecalendar",
            "work@example.test",
        ));

        let hosted_factory = composio_hosted_factory(relay.config(fake.server_origin.clone())?);
        let connectors = Connectors::new(Deps {
            db,
            tabs: Arc::new(FakePersonTabs::empty()),
            billing: billing.clone(),
            rules: RULES,
            waits: fast_waits(),
            hosted_provider_factory: Some(hosted_factory),
            cancel: CancellationToken::new(),
            read_dirs: Deps::static_read_dirs(vec![dir.path().join("Downloads")]),
        });
        connectors
            .seed_account_for_test(AccountRow {
                id: AccountId::generate().into_inner(),
                connector: "googlecalendar".to_string(),
                label: "work".to_string(),
                address: Some("work@example.test".to_string()),
                address_confirmed: true,
                provider_account_id: provider_acc.as_str().to_string(),
                access: AccountAccess::ReadAndChange,
                state: AccountRowState::Active,
                needs_sign_in: false,
                created_ms: 1_764_772_200_000,
            })
            .await?;

        // Warm overview and clear request log before injecting a 401 strictly on execute.
        let _ = connectors.overview(None).await?;
        let stale_bearer = billing
            .signed_licence()
            .await
            .ok_or_else(|| anyhow::anyhow!("missing licence"))?
            .bearer();
        relay.clear_requests();
        relay.script(
            "POST /tool_router/session/*/execute",
            RelayScript::NotSent {
                status: StatusCode::UNAUTHORIZED,
                body: json!({ "code": "licence_expired", "message": "Licence expired" }),
            },
        );

        let refreshes_before = gateway.count("POST", "/v1/licence/refresh");
        let exec_before = fake.execute_count();
        let called = connectors
            .call(
                Call {
                    action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                    account: "work".to_string(),
                    input: json!({
                        "summary": "Relay 401 retry event",
                        "start_datetime": SHOWTIME
                    }),
                    key: Some("relay-401-change-1".to_string()),
                    after_check: false,
                },
                || Ok(()),
            )
            .await?;
        assert!(matches!(called, Called::Done { .. }), "got {called:?}");
        assert_eq!(
            gateway.count("POST", "/v1/licence/refresh"),
            refreshes_before + 1
        );
        let exec_reqs: Vec<_> = relay
            .requests()
            .into_iter()
            .filter(|r| r.method == "POST" && r.path.ends_with("/execute"))
            .collect();
        assert_eq!(
            exec_reqs.len(),
            2,
            "execute must retry once with fresh licence"
        );
        assert_eq!(
            exec_reqs[0].authorization.as_deref(),
            Some(format!("Bearer {stale_bearer}").as_str())
        );
        assert_ne!(
            exec_reqs[0].authorization, exec_reqs[1].authorization,
            "retry on execute must carry the freshly refreshed bearer"
        );
        assert_eq!(
            fake.execute_count(),
            exec_before + 1,
            "provider stand-in must see the change exactly once"
        );
    }

    // C. Second 401 -> RefusedBeforeRun (never Unauthorized, never Unclear, no third try, no KeyRejected).
    {
        let dir = tempfile::tempdir()?;
        let db = Database::open(dir.path().join("401_twice.sqlite")).await?;
        let (gateway, billing) = start_ultrafast_billing(dir.path()).await?;
        let provider_user = derived_provider_user(&billing).await?;
        let provider_acc = ProviderAccountId::new("ca_401_twice");
        fake.add_account(active_account(
            DEFAULT_PROJECT,
            &provider_user,
            provider_acc.as_str(),
            "googlecalendar",
            "work@example.test",
        ));

        let adapter =
            Composio::new_hosted(relay.config(fake.server_origin.clone())?, billing.clone())?;
        let _ = adapter.accounts().await?;
        adapter.prepare(std::slice::from_ref(&provider_acc)).await?;
        let spec = adapter
            .action("GOOGLECALENDAR_CREATE_EVENT")
            .await?
            .ok_or_else(|| anyhow::anyhow!("missing tool"))?;

        relay.clear_requests();
        relay.set_reject_all_bearers(true);
        let refreshes_before = gateway.count("POST", "/v1/licence/refresh");
        let exec_before = fake.execute_count();

        let err = adapter
            .run(
                &provider_acc,
                &spec,
                &json!({ "summary": "Blocked twice", "start_datetime": SHOWTIME }),
            )
            .await
            .err()
            .ok_or_else(|| anyhow::anyhow!("expected error on double 401"))?;
        assert!(
            matches!(
                err,
                ProviderError::RelayRefusedBeforeSend {
                    kind: RejectKind::Permission,
                    ..
                }
            ),
            "second 401 must be RelayRefusedBeforeSend(Permission), got {err:?}"
        );
        assert_eq!(
            relay.requests().len(),
            2,
            "must send initial + 1 retry and never a third time"
        );
        assert_eq!(
            gateway.count("POST", "/v1/licence/refresh"),
            refreshes_before + 1
        );
        assert_eq!(fake.execute_count(), exec_before);

        // Through Connectors::call on a second independent change inside the 60s UI refresh
        // throttle window (Blocker 5): confirmed 401 `not_sent` MUST NOT be suppressed by the
        // 60s UI throttle; it refreshes once and retries once (2 attempts each, 4 across both).
        let hosted_factory = composio_hosted_factory(relay.config(fake.server_origin.clone())?);
        let connectors = Connectors::new(Deps {
            db,
            tabs: Arc::new(FakePersonTabs::empty()),
            billing: billing.clone(),
            rules: RULES,
            waits: fast_waits(),
            hosted_provider_factory: Some(hosted_factory),
            cancel: CancellationToken::new(),
            read_dirs: Deps::static_read_dirs(vec![dir.path().join("Downloads")]),
        });
        connectors
            .seed_account_for_test(AccountRow {
                id: AccountId::generate().into_inner(),
                connector: "googlecalendar".to_string(),
                label: "work".to_string(),
                address: Some("work@example.test".to_string()),
                address_confirmed: true,
                provider_account_id: provider_acc.as_str().to_string(),
                access: AccountAccess::ReadAndChange,
                state: AccountRowState::Active,
                needs_sign_in: false,
                created_ms: 1_764_772_200_000,
            })
            .await?;

        relay.set_reject_all_bearers(false);
        let _ = connectors.overview(None).await?;
        // Second independent call within the 60s window after the refresh above: double 401 still
        // refreshes once and retries once (2 attempts), then releases the ledger row cleanly.
        tokio::time::sleep(Duration::from_millis(5)).await;
        relay.clear_requests();
        let refreshes_before_second = gateway.count("POST", "/v1/licence/refresh");
        relay.script(
            "POST /tool_router/session/*/execute",
            RelayScript::NotSent {
                status: StatusCode::UNAUTHORIZED,
                body: json!({ "code": "licence_expired", "message": "expired 1" }),
            },
        );
        relay.script(
            "POST /tool_router/session/*/execute",
            RelayScript::NotSent {
                status: StatusCode::UNAUTHORIZED,
                body: json!({ "code": "licence_expired", "message": "expired 2" }),
            },
        );
        let call_err = connectors
            .call(
                Call {
                    action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                    account: "work".to_string(),
                    input: json!({ "summary": "Blocked twice", "start_datetime": SHOWTIME }),
                    key: Some("double-401-change".to_string()),
                    after_check: false,
                },
                || Ok(()),
            )
            .await
            .err()
            .ok_or_else(|| anyhow::anyhow!("expected 401 refusal on change"))?;
        assert!(matches!(
            call_err,
            ConnectorError::Refused {
                kind: Refusal::ProviderRefused {
                    kind: RejectKind::Permission,
                    marked_sent: true,
                    confirmed_not_sent: true,
                },
                ..
            }
        ));
        assert_eq!(
            gateway.count("POST", "/v1/licence/refresh"),
            refreshes_before_second + 1,
            "second independent 401 inside 60s window must still refresh once"
        );
        assert_eq!(
            relay
                .requests()
                .iter()
                .filter(|r| r.method == "POST" && r.path.ends_with("/execute"))
                .count(),
            2,
            "second independent 401 inside 60s window must send initial + 1 retry"
        );
        assert!(
            connectors.list_writes_for_test().await?.is_empty(),
            "401 refusal must release the change ledger row"
        );

        // When the gateway refresh fails, no retry is attempted and the write row is released.
        relay.clear_requests();
        gateway.script(
            "POST /v1/licence/refresh",
            500,
            json!({ "error": "gateway down" }),
            None,
        );
        relay.script(
            "POST /tool_router/session/*/execute",
            RelayScript::NotSent {
                status: StatusCode::UNAUTHORIZED,
                body: json!({ "code": "licence_expired", "message": "expired on gw outage" }),
            },
        );
        let refresh_fail_err = connectors
            .call(
                Call {
                    action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                    account: "work".to_string(),
                    input: json!({ "summary": "Refresh failed", "start_datetime": SHOWTIME }),
                    key: Some("refresh-fail-change".to_string()),
                    after_check: false,
                },
                || Ok(()),
            )
            .await
            .err()
            .ok_or_else(|| anyhow::anyhow!("expected refusal when refresh fails"))?;
        assert!(matches!(
            refresh_fail_err,
            ConnectorError::Refused {
                kind: Refusal::ProviderRefused {
                    kind: RejectKind::Permission,
                    confirmed_not_sent: true,
                    ..
                },
                ..
            }
        ));
        assert_eq!(
            relay
                .requests()
                .iter()
                .filter(|r| r.method == "POST" && r.path.ends_with("/execute"))
                .count(),
            1,
            "failed refresh must not send a retry"
        );
        assert!(connectors.list_writes_for_test().await?.is_empty());

        // Uncertain delivery (`x-neo-delivery: unknown`) on 401 NEVER refreshes and NEVER retries.
        relay.clear_requests();
        let refreshes_before_unknown = gateway.count("POST", "/v1/licence/refresh");
        relay.script(
            "POST /tool_router/session/*/execute",
            RelayScript::Unknown {
                status: StatusCode::UNAUTHORIZED,
                body: json!({ "code": "upstream_error", "message": "ambiguous 401" }),
            },
        );
        let unknown_err = connectors
            .call(
                Call {
                    action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                    account: "work".to_string(),
                    input: json!({ "summary": "Unknown 401", "start_datetime": SHOWTIME }),
                    key: Some("unknown-401-change".to_string()),
                    after_check: false,
                },
                || Ok(()),
            )
            .await;
        assert!(matches!(
            unknown_err,
            Err(ConnectorError::Unanswered { .. })
        ));
        assert_eq!(
            gateway.count("POST", "/v1/licence/refresh"),
            refreshes_before_unknown,
            "unknown delivery must never trigger a licence refresh"
        );
        assert_eq!(
            relay
                .requests()
                .iter()
                .filter(|r| r.method == "POST" && r.path.ends_with("/execute"))
                .count(),
            1,
            "unknown delivery must never retry"
        );

        // Concurrent 401s carrying the same stale bearer share one refresh while still entitled.
        tokio::time::sleep(Duration::from_millis(5)).await;
        let stale_concurrent = billing
            .signed_licence()
            .await
            .ok_or_else(|| anyhow::anyhow!("missing licence"))?
            .bearer();
        relay.reject_bearer(stale_concurrent);
        let refreshes_before_concurrent = gateway.count("POST", "/v1/licence/refresh");
        let (r1, r2) = tokio::join!(adapter.accounts(), adapter.accounts());
        assert_eq!(r1?.len(), 1);
        assert_eq!(r2?.len(), 1);
        assert_eq!(
            gateway.count("POST", "/v1/licence/refresh"),
            refreshes_before_concurrent + 1,
            "concurrent 401s on the same stale bearer must reuse the single refresh"
        );

        relay.set_reject_all_bearers(true);
        let ov = connectors
            .overview_with_freshness(None, OverviewFreshness::Retry)
            .await?;
        assert_eq!(ov.setup, ConnectorsSetupState::Unreachable);
        relay.set_reject_all_bearers(false);
    }

    // D. When a 401 triggers a refresh that discovers the plan ended, no retry is sent and
    //    overview flips to not_set_up / needs_plan.
    {
        let dir = tempfile::tempdir()?;
        let db = Database::open(dir.path().join("401_plan_ended.sqlite")).await?;
        let (gateway, billing) = start_ultrafast_billing(dir.path()).await?;
        let hosted_factory = composio_hosted_factory(relay.config(fake.server_origin.clone())?);
        let connectors = Connectors::new(Deps {
            db,
            tabs: Arc::new(FakePersonTabs::empty()),
            billing,
            rules: RULES,
            waits: fast_waits(),
            hosted_provider_factory: Some(hosted_factory),
            cancel: CancellationToken::new(),
            read_dirs: Deps::static_read_dirs(vec![dir.path().join("Downloads")]),
        });
        assert!(connectors.configured());
        gateway.set_plan(None);
        relay.clear_requests();
        relay.set_reject_all_bearers(true);
        let ov_ended = connectors
            .overview_with_freshness(None, OverviewFreshness::Retry)
            .await?;
        assert_eq!(ov_ended.setup, ConnectorsSetupState::NotSetUp);
        assert_eq!(ov_ended.hosted, ConnectorsHostedState::NeedsPlan);
        assert!(!connectors.configured());
        assert_eq!(
            relay
                .requests()
                .iter()
                .filter(|r| r.path == "/v1/connectors/connected_accounts")
                .count(),
            1,
            "401 discovering plan loss must not send a retry"
        );
        relay.set_reject_all_bearers(false);
    }

    relay.shutdown().await;
    fake.shutdown().await;
    Ok(())
}

// =========================================================================
// 6. 429 limit_reached: refusal before run with resetsAt; agent call reports not_sent
// =========================================================================

#[tokio::test]
async fn relay_429_limit_reached_carries_resets_at_and_agent_call_reports_not_sent()
-> anyhow::Result<()> {
    let fake = FakeComposio::start().await?;
    add_mixed_flow_tools(&fake);
    let relay = FakeRelay::start(
        fake.base_url.clone(),
        DEFAULT_KEY,
        signing_key().verifying_key(),
    )
    .await?;
    let gateway = FakeGateway::start().await?;
    let harness = start_on_plan(&fake, &relay, &gateway).await?;

    let provider_user = derived_provider_user(&harness.state.billing).await?;
    let gmail_id = ProviderAccountId::new("ca_429_gmail");
    let gcal_id = ProviderAccountId::new("ca_429_gcal");
    fake.add_account(active_account(
        DEFAULT_PROJECT,
        &provider_user,
        gmail_id.as_str(),
        "gmail",
        "personal@example.test",
    ));
    fake.add_account(active_account(
        DEFAULT_PROJECT,
        &provider_user,
        gcal_id.as_str(),
        "googlecalendar",
        "work@example.test",
    ));
    harness
        .state
        .connectors
        .seed_account_for_test(AccountRow {
            id: AccountId::generate().into_inner(),
            connector: "gmail".to_string(),
            label: "personal".to_string(),
            address: Some("personal@example.test".to_string()),
            address_confirmed: true,
            provider_account_id: gmail_id.as_str().to_string(),
            access: AccountAccess::Read,
            state: AccountRowState::Active,
            needs_sign_in: false,
            created_ms: 1_764_772_200_000,
        })
        .await?;
    harness
        .state
        .connectors
        .seed_account_for_test(AccountRow {
            id: AccountId::generate().into_inner(),
            connector: "googlecalendar".to_string(),
            label: "work".to_string(),
            address: Some("work@example.test".to_string()),
            address_confirmed: true,
            provider_account_id: gcal_id.as_str().to_string(),
            access: AccountAccess::ReadAndChange,
            state: AccountRowState::Active,
            needs_sign_in: false,
            created_ms: 1_764_772_200_000,
        })
        .await?;

    let resets_at = "2026-12-27T06:00:00Z";
    let session = harness.connect("Rate Limit Agent").await?;

    // A. Direct adapter check: 429 limit_reached -> RelayRefusedBeforeSend(RateLimit) with resetsAt.
    {
        let adapter = Composio::new_hosted(
            relay.config(fake.server_origin.clone())?,
            (*harness.state.billing).clone(),
        )?;
        let _ = adapter.accounts().await?;
        adapter.prepare(std::slice::from_ref(&gmail_id)).await?;
        let spec = gmail_fetch_spec();
        relay.script(
            "POST /tool_router/session/*/execute",
            RelayScript::NotSent {
                status: StatusCode::TOO_MANY_REQUESTS,
                body: json!({
                    "code": "limit_reached",
                    "message": format!("Hourly connector limit reached: {}", "x".repeat(600)),
                    "scope": "hour",
                    "resetsAt": resets_at
                }),
            },
        );
        let err = adapter
            .run(&gmail_id, &spec, &json!({}))
            .await
            .err()
            .ok_or_else(|| anyhow::anyhow!("expected 429 error"))?;
        match err {
            ProviderError::RelayRefusedBeforeSend { kind, message } => {
                assert_eq!(kind, RejectKind::RateLimit);
                assert!(
                    message.contains(resets_at),
                    "429 message must include resetsAt: {message}"
                );
            }
            other => anyhow::bail!("expected RelayRefusedBeforeSend(RateLimit), got {other:?}"),
        }
    }

    // B. Through real MCP `neo.callConnector`: reviewed read reports delivery `not_sent`,
    //    `retryable: true`, and carries resetsAt.
    let exec_before = fake.execute_count();
    relay.script(
        "POST /tool_router/session/*/execute",
        RelayScript::NotSent {
            status: StatusCode::TOO_MANY_REQUESTS,
            body: json!({
                "code": "limit_reached",
                "message": "Connector rate limit reached",
                "scope": "hour",
                "resetsAt": resets_at
            }),
        },
    );
    let read_res = harness
        .run(
            &session,
            r#"
            try {
                return await neo.callConnector({
                    action: 'GMAIL_FETCH_EMAILS',
                    account: 'personal',
                    input: { query: 'test' }
                });
            } catch (err) {
                return { code: err.code, delivery: err.delivery, retryable: err.retryable, message: err.message };
            }
            "#,
        )
        .await?;
    let val = DesktopHarness::run_json(&read_res);
    assert_eq!(val["code"], "host_error", "{val}");
    assert_eq!(val["delivery"], "not_sent", "{val}");
    assert_eq!(val["retryable"], true, "{val}");
    let msg = val["message"].as_str().unwrap_or_default();
    assert!(msg.contains("rate_limit"), "{msg}");
    assert!(msg.contains(resets_at), "{msg}");
    assert_eq!(fake.execute_count(), exec_before);

    // C. Blocker 4: Through real MCP `neo.callConnector`, a calendar CHANGE refused with relay 429
    //    `x-neo-delivery: not_sent` reports `delivery: "not_sent"` and `retryable: true` (never
    //    `done`), carries resetsAt, makes 0 upstream executes, and releases the SQLite write row
    //    so a subsequent retry with the same key succeeds cleanly.
    relay.script(
        "POST /tool_router/session/*/execute",
        RelayScript::NotSent {
            status: StatusCode::TOO_MANY_REQUESTS,
            body: json!({
                "code": "limit_reached",
                "message": "Daily connector limit reached",
                "scope": "day",
                "resetsAt": resets_at
            }),
        },
    );
    let change_mcp_res = harness
        .run(
            &session,
            r#"
            try {
                return await neo.callConnector({
                    action: 'GOOGLECALENDAR_CREATE_EVENT',
                    account: 'work',
                    input: { summary: 'Rate limited', start_datetime: '2026-12-27T19:00:00' },
                    key: 'rl-change-mcp-1'
                });
            } catch (err) {
                return { code: err.code, delivery: err.delivery, retryable: err.retryable, message: err.message };
            }
            "#,
        )
        .await?;
    let change_val = DesktopHarness::run_json(&change_mcp_res);
    assert_eq!(change_val["code"], "host_error", "{change_val}");
    assert_eq!(change_val["delivery"], "not_sent", "{change_val}");
    assert_eq!(change_val["retryable"], true, "{change_val}");
    let change_msg = change_val["message"].as_str().unwrap_or_default();
    assert!(change_msg.contains("rate_limit"), "{change_msg}");
    assert!(change_msg.contains(resets_at), "{change_msg}");
    assert_eq!(fake.execute_count(), exec_before);
    assert!(
        harness
            .state
            .connectors
            .list_writes_for_test()
            .await?
            .is_empty(),
        "429 not_sent must release the change ledger row"
    );

    // Retrying the same key once the 429 clears succeeds cleanly (proving retryability end-to-end).
    let retry_ok = harness
        .run(
            &session,
            r#"
            return await neo.callConnector({
                action: 'GOOGLECALENDAR_CREATE_EVENT',
                account: 'work',
                input: { summary: 'Rate limited', start_datetime: '2026-12-27T19:00:00' },
                key: 'rl-change-mcp-1'
            });
            "#,
        )
        .await?;
    let retry_val = DesktopHarness::run_json(&retry_ok);
    assert_eq!(retry_val["status"], "done", "{retry_val}");
    assert_eq!(fake.execute_count(), exec_before + 1);

    // D. Ambiguous (`x-neo-delivery: unknown`) on an MCP write STILL settles `delivery: "unknown"`
    //    and `retryable: false`, preserving the send guard.
    relay.script(
        "POST /tool_router/session/*/execute",
        RelayScript::Unknown {
            status: StatusCode::BAD_GATEWAY,
            body: json!({ "code": "upstream_error", "message": "upstream timed out" }),
        },
    );
    let unknown_mcp = harness
        .run(
            &session,
            r#"
            try {
                return await neo.callConnector({
                    action: 'GOOGLECALENDAR_CREATE_EVENT',
                    account: 'work',
                    input: { summary: 'Ambiguous write', start_datetime: '2026-12-27T19:00:00' },
                    key: 'rl-change-unknown-1'
                });
            } catch (err) {
                return { code: err.code, delivery: err.delivery, retryable: err.retryable };
            }
            "#,
        )
        .await?;
    let raw_unknown = unknown_mcp["content"][0]["text"]
        .as_str()
        .unwrap_or_default();
    let unknown_val: Value = serde_json::from_str(raw_unknown.lines().next().unwrap_or_default())?;
    assert_eq!(unknown_val["delivery"], "unknown", "{unknown_val}");
    assert_eq!(unknown_val["retryable"], false, "{unknown_val}");

    harness.shutdown().await;
    relay.shutdown().await;
    fake.shutdown().await;
    Ok(())
}

// =========================================================================
// 7. session_gone: adapter forgets session, creates a new session, call succeeds
// =========================================================================

#[tokio::test]
async fn relay_session_gone_makes_new_session_and_call_succeeds() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let fake = FakeComposio::start().await?;
    let relay = FakeRelay::start(
        fake.base_url.clone(),
        DEFAULT_KEY,
        signing_key().verifying_key(),
    )
    .await?;
    let (_gw, billing) = start_ultrafast_billing(dir.path()).await?;
    let provider_user = derived_provider_user(&billing).await?;
    let acc_a = ProviderAccountId::new("ca_sg_a");
    let acc_b = ProviderAccountId::new("ca_sg_b");
    fake.add_account(active_account(
        DEFAULT_PROJECT,
        &provider_user,
        acc_a.as_str(),
        "gmail",
        "a@example.test",
    ));
    fake.add_account(active_account(
        DEFAULT_PROJECT,
        &provider_user,
        acc_b.as_str(),
        "gmail",
        "b@example.test",
    ));

    let adapter = Composio::new_hosted(relay.config(fake.server_origin.clone())?, billing)?;
    let _ = adapter.accounts().await?;
    adapter.prepare(std::slice::from_ref(&acc_a)).await?;
    let spec = gmail_fetch_spec();
    let _ = adapter.run(&acc_a, &spec, &json!({})).await?;

    // A. Cross-app search hits relay 404 session_gone (not_sent) -> adapter creates new session and search succeeds!
    relay.forget_sessions();
    let creates_before = fake.session_create_count();
    let found = adapter.search("email messages", None, 2).await?;
    assert!(!found.is_empty());
    assert_eq!(fake.session_create_count(), creates_before + 1);

    // B. Execute hits relay 404 session_gone (not_sent) -> forgets session -> next prepare + run creates new session and succeeds!
    adapter.prepare(std::slice::from_ref(&acc_a)).await?;
    relay.forget_sessions();
    let exec_before = fake.execute_count();
    let gone = adapter.run(&acc_a, &spec, &json!({})).await;
    assert!(matches!(
        gone,
        Err(ProviderError::RelayRefusedBeforeSend {
            kind: RejectKind::SessionGone,
            ..
        })
    ));
    assert_eq!(fake.execute_count(), exec_before);
    let creates_before_run = fake.session_create_count();
    adapter.prepare(std::slice::from_ref(&acc_a)).await?;
    assert_eq!(fake.session_create_count(), creates_before_run + 1);
    let ok = adapter.run(&acc_a, &spec, &json!({})).await?;
    assert_eq!(ok.as_value()["ok"], json!(true));

    // C. Prepare PATCH hits relay 404 session_gone (not_sent) -> forgets session -> next prepare creates new session and succeeds!
    relay.forget_sessions();
    let patch_gone = adapter.prepare(&[acc_a.clone(), acc_b.clone()]).await;
    assert!(matches!(
        patch_gone,
        Err(ProviderError::RelayRefusedBeforeSend {
            kind: RejectKind::SessionGone,
            ..
        })
    ));
    let creates_before_patch = fake.session_create_count();
    adapter.prepare(&[acc_a.clone(), acc_b.clone()]).await?;
    assert_eq!(fake.session_create_count(), creates_before_patch + 1);
    let ok_b = adapter.run(&acc_b, &spec, &json!({})).await?;
    assert_eq!(ok_b.as_value()["ok"], json!(true));

    // D. Link hits relay 404 session_gone (not_sent) -> forgets link session -> next link creates new session and succeeds!
    let _ = adapter.link("gmail", "first-link").await?;
    relay.forget_sessions();
    let link_gone = adapter.link("gmail", "second-link").await;
    assert!(matches!(
        link_gone,
        Err(ProviderError::RelayRefusedBeforeSend {
            kind: RejectKind::SessionGone,
            ..
        })
    ));
    let link_ok = adapter.link("gmail", "third-link").await?;
    assert_eq!(link_ok.redirect_url.host_str(), Some(COMPOSIO_CONSENT_HOST));

    relay.shutdown().await;
    fake.shutdown().await;
    Ok(())
}

// =========================================================================
// 8. Delivery `unknown` AND missing delivery header -> unknown -> write_unresolved -> afterCheck sends once
// =========================================================================

#[tokio::test]
async fn relay_unknown_and_missing_header_on_change_settle_unknown_then_after_check_sends_once()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Database::open(dir.path().join("unknown_delivery.sqlite")).await?;
    let fake = FakeComposio::start().await?;
    add_mixed_flow_tools(&fake);
    let relay = FakeRelay::start(
        fake.base_url.clone(),
        DEFAULT_KEY,
        signing_key().verifying_key(),
    )
    .await?;
    let (_gw, billing) = start_ultrafast_billing(dir.path()).await?;
    let provider_user = derived_provider_user(&billing).await?;
    let gcal_id = ProviderAccountId::new("ca_unknown_gcal");
    fake.add_account(active_account(
        DEFAULT_PROJECT,
        &provider_user,
        gcal_id.as_str(),
        "googlecalendar",
        "work@example.test",
    ));

    let hosted_factory = composio_hosted_factory(relay.config(fake.server_origin.clone())?);
    let connectors = Connectors::new(Deps {
        db,
        tabs: Arc::new(FakePersonTabs::empty()),
        billing,
        rules: RULES,
        waits: fast_waits(),
        hosted_provider_factory: Some(hosted_factory),
        cancel: CancellationToken::new(),
        read_dirs: Deps::static_read_dirs(vec![dir.path().join("Downloads")]),
    });
    connectors
        .seed_account_for_test(AccountRow {
            id: AccountId::generate().into_inner(),
            connector: "googlecalendar".to_string(),
            label: "work".to_string(),
            address: Some("work@example.test".to_string()),
            address_confirmed: true,
            provider_account_id: gcal_id.as_str().to_string(),
            access: AccountAccess::ReadAndChange,
            state: AccountRowState::Active,
            needs_sign_in: false,
            created_ms: 1_764_772_200_000,
        })
        .await?;

    for (label, script) in [
        (
            "delivery-unknown",
            RelayScript::Unknown {
                status: StatusCode::BAD_GATEWAY,
                body: json!({ "code": "upstream_error", "message": "upstream timed out" }),
            },
        ),
        (
            "missing-delivery-header",
            RelayScript::MissingHeader {
                status: StatusCode::OK,
                body: json!({ "result_type": "completed", "data": { "ok": true } }),
            },
        ),
    ] {
        let key = format!("key-{label}");
        let input = json!({
            "summary": format!("Event {label}"),
            "start_datetime": SHOWTIME
        });
        relay.script("POST /tool_router/session/*/execute", script);

        // 1. Change settles `unknown` (Unanswered).
        let first = connectors
            .call(
                Call {
                    action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                    account: "work".to_string(),
                    input: input.clone(),
                    key: Some(key.clone()),
                    after_check: false,
                },
                || Ok(()),
            )
            .await;
        assert!(
            matches!(first, Err(ConnectorError::Unanswered { .. })),
            "{label}: expected Unanswered, got {first:?}"
        );

        // 2. Same key without afterCheck returns `write_unresolved` with 0 upstream sends.
        let exec_before = fake.execute_count();
        let second = connectors
            .call(
                Call {
                    action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                    account: "work".to_string(),
                    input: input.clone(),
                    key: Some(key.clone()),
                    after_check: false,
                },
                || Ok(()),
            )
            .await?;
        assert!(
            matches!(second, Called::WriteUnresolved { .. }),
            "{label}: expected WriteUnresolved, got {second:?}"
        );
        assert_eq!(fake.execute_count(), exec_before);

        // 3. afterCheck: true sends to the provider stand-in exactly once more and settles done.
        let third = connectors
            .call(
                Call {
                    action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                    account: "work".to_string(),
                    input: input.clone(),
                    key: Some(key.clone()),
                    after_check: true,
                },
                || Ok(()),
            )
            .await?;
        assert!(
            matches!(third, Called::Done { .. }),
            "{label}: expected Done after afterCheck, got {third:?}"
        );
        assert_eq!(fake.execute_count(), exec_before + 1);

        // 4. Subsequent repeat returns `already_done` with zero extra upstream sends.
        let fourth = connectors
            .call(
                Call {
                    action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                    account: "work".to_string(),
                    input,
                    key: Some(key),
                    after_check: false,
                },
                || Ok(()),
            )
            .await?;
        assert!(matches!(fourth, Called::AlreadyDone { .. }));
        assert_eq!(fake.execute_count(), exec_before + 1);
    }

    relay.shutdown().await;
    fake.shutdown().await;
    Ok(())
}

// =========================================================================
// 9. Mixed browser + connector proof in relay form (uncommitted AND committed lost-reply cases)
// =========================================================================

#[tokio::test]
async fn mixed_browser_and_connector_proof_passes_in_relay_form_even_when_interrupted()
-> anyhow::Result<()> {
    let site = BookingSite::start().await?;
    let fake = FakeComposio::start().await?;
    add_mixed_flow_tools(&fake);
    let relay = FakeRelay::start(
        fake.base_url.clone(),
        DEFAULT_KEY,
        signing_key().verifying_key(),
    )
    .await?;
    let gateway = FakeGateway::start().await?;
    gateway.set_plan(Some(FakeGateway::active_plan()));
    let hosted_factory = composio_hosted_factory(relay.config(fake.server_origin.clone())?);

    let harness = DesktopHarness::start_configured(
        world_with_booking(Some(&site.origin)),
        false,
        DesktopOptions {
            decisions_url: Some(relay.worker_url.clone()),
            billing_config: Some(gateway.config()?),
            connectors: Some((hosted_factory, fast_waits(), RULES)),
            ..Default::default()
        },
    )
    .await?;
    harness
        .state
        .billing
        .activate(Secret::new(LICENCE_KEY.to_string()), None)
        .await
        .map_err(|err| anyhow::anyhow!("{err:?}"))?;
    harness.state.sync_ultrafast_with_plan().await;

    let provider_user = derived_provider_user(&harness.state.billing).await?;
    let gmail_id = ProviderAccountId::new("ca_mixed_gmail");
    let gcal_id = ProviderAccountId::new("ca_mixed_gcal");
    fake.add_account(active_account(
        DEFAULT_PROJECT,
        &provider_user,
        gmail_id.as_str(),
        "gmail",
        "personal@example.test",
    ));
    fake.add_account(active_account(
        DEFAULT_PROJECT,
        &provider_user,
        gcal_id.as_str(),
        "googlecalendar",
        "work@example.test",
    ));
    harness
        .state
        .connectors
        .seed_account_for_test(AccountRow {
            id: AccountId::generate().into_inner(),
            connector: "gmail".to_string(),
            label: "personal".to_string(),
            address: Some("personal@example.test".to_string()),
            address_confirmed: true,
            provider_account_id: gmail_id.as_str().to_string(),
            access: AccountAccess::Read,
            state: AccountRowState::Active,
            needs_sign_in: false,
            created_ms: 1_764_772_200_000,
        })
        .await?;
    harness
        .state
        .connectors
        .seed_account_for_test(AccountRow {
            id: AccountId::generate().into_inner(),
            connector: "googlecalendar".to_string(),
            label: "work".to_string(),
            address: Some("work@example.test".to_string()),
            address_confirmed: true,
            provider_account_id: gcal_id.as_str().to_string(),
            access: AccountAccess::ReadAndChange,
            state: AccountRowState::Active,
            needs_sign_in: false,
            created_ms: 1_764_772_200_000,
        })
        .await?;

    let pdf_bytes = b"%PDF-1.4 hosted-movie-ticket-TEST-42".to_vec();
    fake.register_file(
        "/projects/pr_hosted/ticket-TEST-42.pdf",
        FakeFile::Bytes {
            content_type: "application/pdf",
            bytes: pdf_bytes.clone(),
        },
    );
    let ticket_url = fake.allowed_file_url("/projects/pr_hosted/ticket-TEST-42.pdf")?;

    // Script the Gmail fetch -> attachment descriptor -> and interrupt calendar execute with relay `unknown`!
    fake.script_execute(ScriptedReply::Json {
        status: StatusCode::OK,
        body: json!({
            "result_type": "completed",
            "data": {
                "messages": [{
                    "id": "msg_42",
                    "subject": "Tickets TEST-42",
                    "attachments": [{ "attachmentId": "att_42", "filename": "ticket-TEST-42.pdf" }]
                }]
            }
        }),
    });
    fake.script_execute(ScriptedReply::Json {
        status: StatusCode::OK,
        body: json!({
            "result_type": "completed",
            "data": {
                "file": {
                    "s3url": ticket_url.as_str(),
                    "name": "ticket-TEST-42.pdf",
                    "mimetype": "application/pdf"
                }
            }
        }),
    });
    // Let the two Gmail reads pass through, then return relay `unknown` on the calendar create.
    relay.script(
        "POST /tool_router/session/*/execute",
        RelayScript::PassThrough,
    );
    relay.script(
        "POST /tool_router/session/*/execute",
        RelayScript::PassThrough,
    );
    relay.script(
        "POST /tool_router/session/*/execute",
        RelayScript::Unknown {
            status: StatusCode::BAD_GATEWAY,
            body: json!({ "code": "upstream_error", "message": "connection dropped after booking" }),
        },
    );

    let session = harness.connect("Mixed Relay Proof").await?;
    let booking_url_lit = serde_json::to_string(&site.booking_url())?;
    let mixed_script = format!(
        r#"
        const {{ accounts }} = await neo.searchConnectors({{}});
        const gmail = accounts.find(a => a.connector === 'gmail' && a.label === 'personal' && a.status === 'connected');
        const gcal = accounts.find(a => a.connector === 'googlecalendar' && a.label === 'work' && a.status === 'connected');
        if (!gmail || !gcal) return {{ status: 'missing_accounts' }};

        const task = await neo.createTask('movie night hosted');
        const page = await task.newPage();
        await page.goto({booking_url_lit});
        await page.getByRole('button', {{ name: 'Book' }}).click();
        const ref = await page.getByTestId('booking-ref').innerText();
        const starts = await page.getByTestId('showtime').getAttribute('datetime');

        const found = await neo.callConnector({{
          action: 'GMAIL_FETCH_EMAILS', account: 'personal',
          input: {{ query: `subject:"${{ref}}" has:attachment`, max_results: 1 }}
        }});
        const msg = found.data.messages[0];
        const att = msg.attachments[0];
        const got = await neo.callConnector({{
          action: 'GMAIL_GET_ATTACHMENT', account: 'personal',
          input: {{ message_id: msg.id, attachment_id: att.attachmentId, file_name: `ticket-${{ref}}.pdf` }}
        }});
        const ticketPath = got.data.file.path;

        try {{
          const event = await neo.callConnector({{
            action: 'GOOGLECALENDAR_CREATE_EVENT', account: 'work', key: `movie:${{ref}}`,
            input: {{ summary: `Movie ${{ref}}`, start_datetime: starts, timezone: 'America/Los_Angeles',
                     event_duration_hour: 2, create_meeting_room: false, send_updates: 'none' }}
          }});
          return {{ ref, ticketPath, event: event.status }};
        }} catch (err) {{
          return {{ ref, ticketPath, interrupted: err.delivery }};
        }}
        "#
    );

    let run1 = harness.run(&session, &mixed_script).await?;
    let raw1 = run1["content"][0]["text"].as_str().unwrap_or_default();
    assert!(
        raw1.contains("[unknown outcome]"),
        "expected unknown-outcome footer on interrupted hosted change, got: {raw1}"
    );
    let first_line = raw1.lines().next().unwrap_or_default();
    let val1: Value = serde_json::from_str(first_line)
        .map_err(|err| anyhow::anyhow!("failed to parse run1 JSON ({err}): {raw1}"))?;
    assert_eq!(val1["ref"], "TEST-42", "{val1}");
    assert_eq!(val1["interrupted"], "unknown", "{val1}");
    let ticket_path = val1["ticketPath"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("missing ticketPath: {val1}"))?;
    assert_eq!(std::fs::read(ticket_path)?, pdf_bytes);
    assert_eq!(site.submits(), 1, "booking must happen exactly once");

    // Resume from order page without `afterCheck` -> `write_unresolved` (no double booking, no execute).
    let order_url_lit = serde_json::to_string(&site.order_url("TEST-42"))?;
    let exec_before_resume = fake.execute_count();
    let resume_check = harness
        .run(
            &session,
            &format!(
                r#"
                const task = await neo.createTask('resume check');
                const page = await task.newPage();
                await page.goto({order_url_lit});
                const ref = await page.getByTestId('booking-ref').innerText();
                const starts = await page.getByTestId('showtime').getAttribute('datetime');
                const ev1 = await neo.callConnector({{
                  action: 'GOOGLECALENDAR_CREATE_EVENT', account: 'work', key: `movie:${{ref}}`,
                  input: {{ summary: `Movie ${{ref}}`, start_datetime: starts, timezone: 'America/Los_Angeles',
                           event_duration_hour: 2, create_meeting_room: false, send_updates: 'none' }}
                }});
                const ev2 = await neo.callConnector({{
                  action: 'GOOGLECALENDAR_CREATE_EVENT', account: 'work', key: `movie:${{ref}}`,
                  afterCheck: true,
                  input: {{ summary: `Movie ${{ref}}`, start_datetime: starts, timezone: 'America/Los_Angeles',
                           event_duration_hour: 2, create_meeting_room: false, send_updates: 'none' }}
                }});
                const ev3 = await neo.callConnector({{
                  action: 'GOOGLECALENDAR_CREATE_EVENT', account: 'work', key: `movie:${{ref}}`,
                  input: {{ summary: `Movie ${{ref}}`, start_datetime: starts, timezone: 'America/Los_Angeles',
                           event_duration_hour: 2, create_meeting_room: false, send_updates: 'none' }}
                }});
                return {{ ev1: ev1.status, ev2: ev2.status, ev3: ev3.status }};
                "#
            ),
        )
        .await?;
    let val2 = DesktopHarness::run_json(&resume_check);
    assert_eq!(val2["ev1"], "write_unresolved", "{val2}");
    assert_eq!(val2["ev2"], "done", "{val2}");
    assert_eq!(val2["ev3"], "already_done", "{val2}");
    assert_eq!(site.submits(), 1, "booking must stay at exactly 1 submit");
    assert_eq!(
        fake.execute_count(),
        exec_before_resume + 1,
        "calendar change must execute exactly once on FakeComposio"
    );

    // Committed-change-with-lost-reply recovery: upstream actually commits the calendar change
    // before the relay returns `unknown`; recovery reads Calendar first, sees the committed event,
    // and avoids sending a duplicate write.
    let exec_before_committed = fake.execute_count();
    relay.script(
        "POST /tool_router/session/*/execute",
        RelayScript::ForwardThenUnknown {
            status: StatusCode::BAD_GATEWAY,
            body: json!({ "code": "upstream_error", "message": "reply dropped after upstream commit" }),
        },
    );
    fake.script_execute(ScriptedReply::Json {
        status: StatusCode::OK,
        body: json!({ "result_type": "completed", "data": { "eventId": "evt_committed_99" } }),
    });
    fake.script_execute(ScriptedReply::Json {
        status: StatusCode::OK,
        body: json!({
            "result_type": "completed",
            "data": { "items": [{ "id": "evt_committed_99", "summary": "Movie TEST-99" }] }
        }),
    });
    let committed_recovery = harness
        .run(
            &session,
            r#"
            let delivery = null;
            try {
              await neo.callConnector({
                action: 'GOOGLECALENDAR_CREATE_EVENT', account: 'work', key: 'movie:TEST-99',
                input: { summary: 'Movie TEST-99', start_datetime: '2026-12-27T19:00:00' }
              });
            } catch (err) {
              delivery = err.delivery;
            }
            const probe = await neo.callConnector({
              action: 'GOOGLECALENDAR_CREATE_EVENT', account: 'work', key: 'movie:TEST-99',
              input: { summary: 'Movie TEST-99', start_datetime: '2026-12-27T19:00:00' }
            });
            const events = await neo.callConnector({
              action: 'GOOGLECALENDAR_EVENTS_LIST', account: 'work',
              input: { query: 'Movie TEST-99' }
            });
            const found = events.data.items.some(item => item.summary === 'Movie TEST-99');
            return { delivery, probe: probe.status, found };
            "#,
        )
        .await?;
    let raw_committed = committed_recovery["content"][0]["text"]
        .as_str()
        .unwrap_or_default();
    let val_committed: Value =
        serde_json::from_str(raw_committed.lines().next().unwrap_or_default())?;
    assert_eq!(val_committed["delivery"], "unknown", "{val_committed}");
    assert_eq!(
        val_committed["probe"], "write_unresolved",
        "{val_committed}"
    );
    assert_eq!(val_committed["found"], true, "{val_committed}");
    // 1 committed create + 1 calendar read = 2 upstream executes (no duplicate create!).
    assert_eq!(fake.execute_count(), exec_before_committed + 2);

    // Every relay request carried Bearer and no x-api-key; file download bypassed relay with no Authorization.
    assert!(
        relay
            .requests()
            .iter()
            .all(|r| r.api_key.is_none() && r.authorization.is_some())
    );
    let file_reqs: Vec<_> = fake
        .requests()
        .into_iter()
        .filter(|r| r.path == "/projects/pr_hosted/ticket-TEST-42.pdf")
        .collect();
    assert_eq!(file_reqs.len(), 1);
    assert!(file_reqs[0].authorization.is_none());

    harness.shutdown().await;
    relay.shutdown().await;
    fake.shutdown().await;
    Ok(())
}

// =========================================================================
// 10. Two labels on one mailbox keep independent duplicate guards in relay form
// =========================================================================

#[tokio::test]
async fn two_labels_on_same_mailbox_keep_independent_duplicate_guards_in_relay_form()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Database::open(dir.path().join("two_labels.sqlite")).await?;
    let fake = FakeComposio::start().await?;
    fake.add_tool(FakeTool {
        slug: "GMAIL_SEND_EMAIL".to_string(),
        name: "Send email".to_string(),
        description: "Send an email from Gmail.".to_string(),
        toolkit_slug: "gmail".to_string(),
        input_parameters: json!({
            "type": "object",
            "properties": {
                "recipient_email": { "type": "string" },
                "subject": { "type": "string" },
                "body": { "type": "string" }
            },
            "required": ["recipient_email", "subject", "body"]
        }),
        tags: vec![],
        search_has_full_schema: false,
    });
    let relay = FakeRelay::start(
        fake.base_url.clone(),
        DEFAULT_KEY,
        signing_key().verifying_key(),
    )
    .await?;
    let (_gw, billing) = start_ultrafast_billing(dir.path()).await?;
    let provider_user = derived_provider_user(&billing).await?;

    let ca_work = ProviderAccountId::new("ca_same_mailbox_work");
    let ca_backup = ProviderAccountId::new("ca_same_mailbox_backup");
    for ca in [&ca_work, &ca_backup] {
        fake.add_account(active_account(
            DEFAULT_PROJECT,
            &provider_user,
            ca.as_str(),
            "gmail",
            "shared@example.test",
        ));
    }

    let hosted_factory = composio_hosted_factory(relay.config(fake.server_origin.clone())?);
    let connectors = Connectors::new(Deps {
        db,
        tabs: Arc::new(FakePersonTabs::empty()),
        billing,
        rules: RULES,
        waits: fast_waits(),
        hosted_provider_factory: Some(hosted_factory),
        cancel: CancellationToken::new(),
        read_dirs: Deps::static_read_dirs(vec![dir.path().join("Downloads")]),
    });

    for (label, ca) in [("work", &ca_work), ("backup", &ca_backup)] {
        connectors
            .seed_account_for_test(AccountRow {
                id: AccountId::generate().into_inner(),
                connector: "gmail".to_string(),
                label: label.to_string(),
                address: Some("shared@example.test".to_string()),
                address_confirmed: true,
                provider_account_id: ca.as_str().to_string(),
                access: AccountAccess::ReadAndChange,
                state: AccountRowState::Active,
                needs_sign_in: false,
                created_ms: 1_764_772_200_000,
            })
            .await?;
    }

    let input = json!({
        "recipient_email": "alice@example.test",
        "subject": "Quarterly update",
        "body": "Hello from hosted relay"
    });
    let key = Some("shared-change-key-1".to_string());

    let exec_before = fake.execute_count();
    let r_work = connectors
        .call(
            Call {
                action: "GMAIL_SEND_EMAIL".to_string(),
                account: "work".to_string(),
                input: input.clone(),
                key: key.clone(),
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    assert!(matches!(r_work, Called::Done { .. }));
    assert_eq!(fake.execute_count(), exec_before + 1);

    // Same mailbox under second label has its own duplicate guard -> runs once too!
    let r_backup = connectors
        .call(
            Call {
                action: "GMAIL_SEND_EMAIL".to_string(),
                account: "backup".to_string(),
                input: input.clone(),
                key: key.clone(),
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    assert!(matches!(r_backup, Called::Done { .. }));
    assert_eq!(fake.execute_count(), exec_before + 2);

    // Retry under the first label answers `already_done` with zero extra upstream sends.
    let r_work_retry = connectors
        .call(
            Call {
                action: "GMAIL_SEND_EMAIL".to_string(),
                account: "work".to_string(),
                input,
                key,
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    assert!(matches!(r_work_retry, Called::AlreadyDone { .. }));
    assert_eq!(fake.execute_count(), exec_before + 2);

    relay.shutdown().await;
    fake.shutdown().await;
    Ok(())
}

// =========================================================================
// 11. Legacy local accounts & writes from prior personal keys read expired and cannot be silently reassigned
// =========================================================================

#[tokio::test]
async fn legacy_local_accounts_and_writes_read_expired_without_silent_reassignment()
-> anyhow::Result<()> {
    let fake = FakeComposio::start().await?;
    let relay = FakeRelay::start(
        fake.base_url.clone(),
        DEFAULT_KEY,
        signing_key().verifying_key(),
    )
    .await?;
    let gateway = FakeGateway::start().await?;
    let harness = start_on_plan(&fake, &relay, &gateway).await?;

    // Place a pre-existing personal `connectors.json` in the server data dir to prove it is untouched.
    let legacy_key_file = harness.state.config.browserclaw_dir.join("connectors.json");
    let legacy_key_bytes =
        br#"{"providerUserId":"usr_prior_personal","apiKey":"cmp_prior_personal_key_canary"}"#;
    std::fs::write(&legacy_key_file, legacy_key_bytes)?;

    let provider_user = derived_provider_user(&harness.state.billing).await?;
    let hosted_gmail = ProviderAccountId::new("ca_hosted_live_1");
    fake.add_account(active_account(
        DEFAULT_PROJECT,
        &provider_user,
        hosted_gmail.as_str(),
        "gmail",
        "hosted@example.test",
    ));

    // Seed one live hosted account and two legacy personal-key accounts absent from the hosted relay.
    let hosted_local_id = AccountId::generate();
    let legacy_disconnect_id = AccountId::generate();
    let legacy_keep_id = AccountId::generate();
    for (local_id, slug, label, ca, email) in [
        (
            &hosted_local_id,
            "gmail",
            "hosted",
            hosted_gmail.as_str(),
            "hosted@example.test",
        ),
        (
            &legacy_disconnect_id,
            "slack",
            "legacy-team",
            "ca_legacy_personal_slack",
            "legacy-slack@example.test",
        ),
        (
            &legacy_keep_id,
            "gmail",
            "legacy-personal",
            "ca_legacy_personal_gmail",
            "legacy@example.test",
        ),
    ] {
        harness
            .state
            .connectors
            .seed_account_for_test(AccountRow {
                id: local_id.as_str().to_string(),
                connector: slug.to_string(),
                label: label.to_string(),
                address: Some(email.to_string()),
                address_confirmed: true,
                provider_account_id: ca.to_string(),
                access: AccountAccess::ReadAndChange,
                state: AccountRowState::Active,
                needs_sign_in: false,
                created_ms: 1_764_772_200_000,
            })
            .await?;
    }

    // Seed an existing write ledger row bound to the legacy Gmail account.
    let db = harness.state.connectors.db_for_test();
    let legacy_intent = "intent_legacy_bound_write_1";
    let _ = db
        .claim_write(ClaimWrite {
            intent: legacy_intent,
            account_id: legacy_keep_id.as_str(),
            connector: "gmail",
            action: "GMAIL_SEND_EMAIL",
            input_hash: "hash_legacy_1",
            after_check: false,
            now_ms: 1_764_772_200_000,
            sending_stale_ms: 90_000,
        })
        .await?;

    // Hosted overview shows hosted account connected and both legacy rows expired.
    let ov = get_overview_http(&harness, Some("no-cache")).await?;
    assert_eq!(ov.setup, ConnectorsSetupState::Ready);
    assert_eq!(ov.hosted, ConnectorsHostedState::On);
    let status_by_label = |label: &str| {
        ov.connectors
            .iter()
            .flat_map(|c| c.accounts.iter())
            .find(|a| a.label == label)
            .map(|a| a.status)
    };
    assert_eq!(
        status_by_label("hosted"),
        Some(ConnectorAccountStatus::Connected)
    );
    assert_eq!(
        status_by_label("legacy-team"),
        Some(ConnectorAccountStatus::Expired)
    );
    assert_eq!(
        status_by_label("legacy-personal"),
        Some(ConnectorAccountStatus::Expired)
    );

    // Agent calls on a legacy account are refused with NeedsAccount(Expired) without ever sending
    // or pinning the legacy provider account ID.
    let call_legacy = harness
        .state
        .connectors
        .call(
            Call {
                action: "GMAIL_FETCH_EMAILS".to_string(),
                account: "legacy-personal".to_string(),
                input: json!({ "query": "test" }),
                key: None,
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    assert!(matches!(
        call_legacy,
        Called::NeedsAccount {
            reason: NeedsAccountReason::Expired,
            ..
        }
    ));

    // A call on the live hosted account pins ONLY `ca_hosted_live_1` (never legacy provider IDs).
    let call_hosted = harness
        .state
        .connectors
        .call(
            Call {
                action: "GMAIL_FETCH_EMAILS".to_string(),
                account: "hosted".to_string(),
                input: json!({ "query": "test" }),
                key: None,
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    assert!(matches!(call_hosted, Called::Done { .. }));
    let session_reqs: Vec<_> = fake
        .requests()
        .into_iter()
        .filter(|r| r.path.contains("/tool_router/session"))
        .collect();
    for req in &session_reqs {
        assert!(
            !req.body.contains("ca_legacy_personal_gmail")
                && !req.body.contains("ca_legacy_personal_slack"),
            "legacy personal accounts must never enter hosted session pins: {req:?}"
        );
    }

    // Disconnecting a legacy personal account removes it locally with ZERO provider DELETE calls.
    let deletes_before = fake
        .requests()
        .into_iter()
        .filter(|r| r.method == "DELETE")
        .count();
    let disconnect_resp = harness
        .http
        .delete(api_url(
            &harness,
            &format!(
                "/api/v1/connectors/accounts/{}",
                legacy_disconnect_id.as_str()
            ),
        )?)
        .header("origin", COCKPIT_ORIGIN)
        .send()
        .await?;
    assert_eq!(disconnect_resp.status(), StatusCode::OK);
    let deletes_after = fake
        .requests()
        .into_iter()
        .filter(|r| r.method == "DELETE")
        .count();
    assert_eq!(
        deletes_after, deletes_before,
        "disconnecting a legacy local account must send zero provider DELETE calls"
    );

    // Existing legacy write row remains bound to its original legacy account_id (never reassigned).
    let writes = harness.state.connectors.list_writes_for_test().await?;
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].intent, legacy_intent);
    assert_eq!(writes[0].account_id, legacy_keep_id.as_str());

    // After plan loss (`hosted: needs_plan`, `setup: not_set_up`), both disconnect and reconnect
    // fail closed with HTTP 503 `not_set_up` without changing entitlement, sending zero relay or
    // provider traffic, and preserving saved local rows until the plan returns.
    let mut configured_rx = harness.state.connectors.watch_configured();
    tokio::time::sleep(Duration::from_millis(5)).await;
    gateway.set_plan(None);
    let _ = harness.state.billing.scheduled_refresh().await;
    tokio::time::timeout(Duration::from_secs(2), configured_rx.wait_for(|val| !*val)).await??;
    assert!(!harness.state.connectors.configured());

    let relay_before_plan_loss_ops = relay.requests().len();
    let fake_before_plan_loss_ops = fake.requests().len();

    let disconnect_lost = harness
        .http
        .delete(api_url(
            &harness,
            &format!("/api/v1/connectors/accounts/{}", hosted_local_id.as_str()),
        )?)
        .header("origin", COCKPIT_ORIGIN)
        .send()
        .await?;
    assert_eq!(disconnect_lost.status(), StatusCode::SERVICE_UNAVAILABLE);
    let disconnect_lost_body: Value = disconnect_lost.json().await?;
    assert_eq!(disconnect_lost_body["code"], "not_set_up");

    let reconnect_lost = harness
        .http
        .post(api_url(&harness, "/api/v1/connectors/requests")?)
        .header("origin", COCKPIT_ORIGIN)
        .json(&json!({
            "accountId": legacy_keep_id.as_str(),
            "access": "read"
        }))
        .send()
        .await?;
    assert_eq!(reconnect_lost.status(), StatusCode::SERVICE_UNAVAILABLE);
    let reconnect_lost_body: Value = reconnect_lost.json().await?;
    assert_eq!(reconnect_lost_body["code"], "not_set_up");

    assert_eq!(relay.requests().len(), relay_before_plan_loss_ops);
    assert_eq!(fake.requests().len(), fake_before_plan_loss_ops);
    assert!(
        db.find_account_by_id(hosted_local_id.as_str())
            .await?
            .is_some(),
        "saved hosted account stays preserved in SQLite across plan loss"
    );
    assert!(
        db.find_account_by_id(legacy_keep_id.as_str())
            .await?
            .is_some(),
        "saved legacy account stays preserved in SQLite across plan loss"
    );

    // Once the plan returns, disconnect works cleanly again.
    tokio::time::sleep(Duration::from_millis(5)).await;
    gateway.set_plan(Some(FakeGateway::active_plan()));
    let _ = harness.state.billing.scheduled_refresh().await;
    tokio::time::timeout(Duration::from_secs(2), configured_rx.wait_for(|val| *val)).await??;
    let disconnect_restored = harness
        .http
        .delete(api_url(
            &harness,
            &format!("/api/v1/connectors/accounts/{}", hosted_local_id.as_str()),
        )?)
        .header("origin", COCKPIT_ORIGIN)
        .send()
        .await?;
    assert_eq!(disconnect_restored.status(), StatusCode::OK);
    assert!(
        db.find_account_by_id(hosted_local_id.as_str())
            .await?
            .is_none(),
        "disconnect succeeds once plan returns"
    );

    // Pre-existing `connectors.json` stayed untouched on disk throughout.
    assert_eq!(std::fs::read(&legacy_key_file)?, legacy_key_bytes);

    harness.shutdown().await;
    relay.shutdown().await;
    fake.shutdown().await;
    Ok(())
}

// =========================================================================
// 12. Dark relay (503 unavailable, 503 paused, 404 no route): setup unreachable, no fallback
// =========================================================================

#[tokio::test]
async fn dark_relay_reports_unreachable_keeps_accounts_with_no_fallback() -> anyhow::Result<()> {
    let fake = FakeComposio::start().await?;
    let relay = FakeRelay::start(
        fake.base_url.clone(),
        DEFAULT_KEY,
        signing_key().verifying_key(),
    )
    .await?;
    let gateway = FakeGateway::start().await?;
    let harness = start_on_plan(&fake, &relay, &gateway).await?;

    let provider_user = derived_provider_user(&harness.state.billing).await?;
    let acc_id = ProviderAccountId::new("ca_dark_relay_1");
    fake.add_account(active_account(
        DEFAULT_PROJECT,
        &provider_user,
        acc_id.as_str(),
        "gmail",
        "dark@example.test",
    ));
    harness
        .state
        .connectors
        .seed_account_for_test(AccountRow {
            id: AccountId::generate().into_inner(),
            connector: "gmail".to_string(),
            label: "work".to_string(),
            address: Some("dark@example.test".to_string()),
            address_confirmed: true,
            provider_account_id: acc_id.as_str().to_string(),
            access: AccountAccess::Read,
            state: AccountRowState::Active,
            needs_sign_in: false,
            created_ms: 1_764_772_200_000,
        })
        .await?;

    // Every dark mode (503 unavailable, 503 paused, 404 without header) reads setup: unreachable and keeps accounts.
    for mode in [
        DarkRelayMode::Unavailable,
        DarkRelayMode::Paused,
        DarkRelayMode::NoRoute,
    ] {
        relay.set_dark_mode(Some(mode));
        let fake_before = fake.requests().len();
        let ov = get_overview_http(&harness, Some("no-cache")).await?;
        assert_eq!(ov.setup, ConnectorsSetupState::Unreachable, "{mode:?}");
        assert_eq!(ov.hosted, ConnectorsHostedState::On, "{mode:?}");
        assert_eq!(
            fake.requests().len(),
            fake_before,
            "{mode:?}: dark relay must never fall back directly to provider"
        );
        let listed_accounts: Vec<_> = ov
            .connectors
            .iter()
            .flat_map(|c| c.accounts.iter())
            .collect();
        assert_eq!(
            listed_accounts.len(),
            1,
            "{mode:?}: saved accounts must stay listed while relay is dark"
        );
        assert_eq!(listed_accounts[0].label, "work");
    }

    // Personal-key setup route stays 404 even during an outage.
    let put_during_outage = harness
        .http
        .put(api_url(&harness, "/api/v1/connectors/setup")?)
        .header("origin", COCKPIT_ORIGIN)
        .json(&json!({ "key": "cmp_no_fallback_key" }))
        .send()
        .await?;
    assert_eq!(put_during_outage.status(), StatusCode::NOT_FOUND);

    // Clearing dark mode recovers cleanly on retry.
    relay.set_dark_mode(None);
    let recovered = get_overview_http(&harness, Some("no-cache")).await?;
    assert_eq!(recovered.setup, ConnectorsSetupState::Ready);
    assert_eq!(recovered.hosted, ConnectorsHostedState::On);

    harness.shutdown().await;
    relay.shutdown().await;
    fake.shutdown().await;
    Ok(())
}

// =========================================================================
// 13. Canary licence and pre-existing canary key file never appear in logs or errors
// =========================================================================

#[tokio::test]
async fn canary_licence_and_legacy_key_file_never_appear_in_logs_or_errors() -> anyhow::Result<()> {
    use tracing::instrument::WithSubscriber as _;

    let logs = LogBuffer::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(logs.clone())
        .with_ansi(false)
        .with_max_level(tracing::Level::TRACE)
        .finish();

    async {
        let dir = tempfile::tempdir()?;
        let canary_legacy_key = "cmp_canary_legacy_file_key_987654321";
        let legacy_file = dir.path().join("connectors.json");
        std::fs::write(
            &legacy_file,
            format!(r#"{{"providerUserId":"usr_legacy","apiKey":"{canary_legacy_key}"}}"#),
        )?;

        let db = Database::open(dir.path().join("canary.sqlite")).await?;
        let fake = FakeComposio::start().await?;
        let relay = FakeRelay::start(
            fake.base_url.clone(),
            DEFAULT_KEY,
            signing_key().verifying_key(),
        )
        .await?;
        let (_gw, billing) = start_ultrafast_billing(dir.path()).await?;
        let canary_licence = billing
            .signed_licence()
            .await
            .ok_or_else(|| anyhow::anyhow!("missing licence"))?
            .bearer();
        let licence_parts: Vec<&str> = canary_licence.split('.').collect();
        let canary_payload = licence_parts[0];
        let canary_sig = licence_parts[1];

        let hosted_factory = composio_hosted_factory(relay.config(fake.server_origin.clone())?);
        let connectors = Connectors::new(Deps {
            db,
            tabs: Arc::new(FakePersonTabs::empty()),
            billing: billing.clone(),
            rules: RULES,
            waits: fast_waits(),
            hosted_provider_factory: Some(hosted_factory),
            cancel: CancellationToken::new(),
            read_dirs: Deps::static_read_dirs(vec![dir.path().join("Downloads")]),
        });
        let _ = connectors.overview(None).await?;

        // Relay echoes the bearer back inside 429, 503, and unknown replies; adapter must redact it.
        let hosted = Composio::new_hosted(relay.config(fake.server_origin.clone())?, billing)?;
        let hosted_debug = format!("{hosted:?}");
        assert!(!hosted_debug.contains(&canary_licence));
        assert!(!hosted_debug.contains(canary_payload));
        assert!(!hosted_debug.contains(canary_sig));

        let mut error_texts = Vec::new();
        for script in [
            RelayScript::NotSent {
                status: StatusCode::TOO_MANY_REQUESTS,
                body: json!({
                    "code": "limit_reached",
                    "message": format!("rate limit for {canary_licence} payload={canary_payload}"),
                    "resetsAt": "2026-12-27T06:00:00Z"
                }),
            },
            RelayScript::NotSent {
                status: StatusCode::SERVICE_UNAVAILABLE,
                body: json!({
                    "code": "connectors_unavailable",
                    "message": format!("unavailable sig={canary_sig}")
                }),
            },
            RelayScript::Unknown {
                status: StatusCode::BAD_GATEWAY,
                body: json!({
                    "code": "upstream_error",
                    "message": format!("upstream failed for {canary_licence}")
                }),
            },
        ] {
            relay.script("GET /connected_accounts", script);
            let err = hosted
                .accounts()
                .await
                .err()
                .ok_or_else(|| anyhow::anyhow!("expected scripted relay error"))?;
            error_texts.push(format!("{err} | {err:?}"));
        }

        relay.shutdown().await;
        fake.shutdown().await;

        let transport_hosted = hosted
            .accounts()
            .await
            .err()
            .map(|e| format!("{e} | {e:?}"));
        if let Some(t) = transport_hosted {
            error_texts.push(t);
        }

        let combined_errors = error_texts.join("\n");
        let combined_logs = logs.text();
        assert!(
            !combined_logs.is_empty(),
            "log buffer must capture real tracing output during the test"
        );
        for secret in [
            canary_licence.as_str(),
            canary_payload,
            canary_sig,
            canary_legacy_key,
        ] {
            assert!(
                !combined_errors.contains(secret),
                "secret leaked into error text: {combined_errors}"
            );
            assert!(
                !combined_logs.contains(secret),
                "secret leaked into tracing logs: {combined_logs}"
            );
        }
        Ok(())
    }
    .with_subscriber(subscriber)
    .await
}

// =========================================================================
// 14. Decisions worker URL wires default hosted factory cleanly
// =========================================================================

#[tokio::test]
async fn default_hosted_provider_factory_wires_decisions_worker_url() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let fake = FakeComposio::start().await?;
    let relay = FakeRelay::start(
        fake.base_url.clone(),
        DEFAULT_KEY,
        signing_key().verifying_key(),
    )
    .await?;
    let (_gw, billing) = start_ultrafast_billing(dir.path()).await?;

    let decisions = Decisions::new(Some(relay.worker_url.clone()));
    let factory = default_hosted_provider_factory(decisions.url())
        .ok_or_else(|| anyhow::anyhow!("expected hosted factory for worker URL"))?;
    let built =
        factory(&billing).ok_or_else(|| anyhow::anyhow!("expected built hosted provider"))?;
    assert_eq!(built.name, COMPOSIO_PROVIDER_NAME);
    assert_eq!(built.consent_hosts, vec![COMPOSIO_CONSENT_HOST]);

    let catalog = built.provider.catalog(None).await?;
    assert!(catalog.iter().any(|c| c.id == "gmail"));
    assert_eq!(relay.requests().len(), 1);
    assert_eq!(relay.requests()[0].path, "/v1/connectors/toolkits");
    assert!(relay.requests()[0].api_key.is_none());
    assert!(relay.requests()[0].authorization.is_some());

    // Without a decisions worker URL, no hosted factory is produced.
    assert!(default_hosted_provider_factory(None).is_none());

    relay.shutdown().await;
    fake.shutdown().await;
    Ok(())
}

// =========================================================================
// 15. Plan ending during an open connect request closes tab and unblocks subsequent connects
// =========================================================================

#[tokio::test]
async fn plan_ending_while_connect_request_is_open_clears_request_and_unblocks_on_return()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Database::open(dir.path().join("open_req_plan_end.sqlite")).await?;
    let fake = FakeComposio::start().await?;
    let relay = FakeRelay::start(
        fake.base_url.clone(),
        DEFAULT_KEY,
        signing_key().verifying_key(),
    )
    .await?;
    let (gateway, billing) = start_ultrafast_billing(dir.path()).await?;

    let tabs = Arc::new(FakePersonTabs::new());
    let cockpit_tab = FakePersonTabs::DEFAULT_COCKPIT_TAB;
    tabs.add_window(10, "default", true);
    tabs.add_cockpit_tab(cockpit_tab, 10, Some("default".to_string()));

    let hosted_factory = composio_hosted_factory(relay.config(fake.server_origin.clone())?);
    let connectors = Connectors::new(Deps {
        db,
        tabs: tabs.clone(),
        billing: billing.clone(),
        rules: RULES,
        waits: fast_waits(),
        hosted_provider_factory: Some(hosted_factory),
        cancel: CancellationToken::new(),
        read_dirs: Deps::static_read_dirs(vec![dir.path().join("Downloads")]),
    });
    let mut configured_rx = connectors.watch_configured();

    // Start a person connect request that enters Authorizing and opens a consent tab.
    let _ = connectors
        .connect(
            ConnectAsk::ByPerson {
                connector: "gmail".to_string(),
                label: "work".to_string(),
                access: Access::Read,
                from: Some(cockpit_tab),
            },
            Duration::ZERO,
        )
        .await?;
    assert_eq!(tabs.open_consent_tabs().len(), 1);

    // End the hosted plan while the connect request is still open.
    tokio::time::sleep(Duration::from_millis(5)).await;
    gateway.set_plan(None);
    let _ = billing.scheduled_refresh().await;
    tokio::time::timeout(Duration::from_secs(2), configured_rx.wait_for(|val| !*val)).await??;

    // Wait briefly for fail_open_request_on_provider_loss to close the consent tab.
    tokio::time::timeout(Duration::from_secs(2), async {
        while !tabs.open_consent_tabs().is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    assert!(tabs.open_consent_tabs().is_empty());

    let ov_after_end = connectors.overview(None).await?;
    assert_eq!(ov_after_end.setup, ConnectorsSetupState::NotSetUp);
    assert_eq!(ov_after_end.hosted, ConnectorsHostedState::NeedsPlan);
    assert!(ov_after_end.request.is_none());

    // When the plan returns, a new connect request opens cleanly (never wedged by request_open).
    tokio::time::sleep(Duration::from_millis(5)).await;
    gateway.set_plan(Some(FakeGateway::active_plan()));
    let _ = billing.scheduled_refresh().await;
    tokio::time::timeout(Duration::from_secs(2), configured_rx.wait_for(|val| *val)).await??;
    let _ = connectors
        .connect(
            ConnectAsk::ByPerson {
                connector: "gmail".to_string(),
                label: "work".to_string(),
                access: Access::Read,
                from: Some(cockpit_tab),
            },
            Duration::ZERO,
        )
        .await?;
    assert_eq!(tabs.open_consent_tabs().len(), 1);

    relay.shutdown().await;
    fake.shutdown().await;
    Ok(())
}

// =========================================================================
// 16. The full app list drops stale tiles on eligibility changes and preserves warm fallback
// =========================================================================

/// A computer on a plan whose hosted relay reaches the loopback provider.
async fn start_on_plan(
    fake: &FakeComposio,
    relay: &FakeRelay,
    gateway: &FakeGateway,
) -> anyhow::Result<DesktopHarness> {
    gateway.set_plan(Some(FakeGateway::active_plan()));
    let hosted_factory = composio_hosted_factory(relay.config(fake.server_origin.clone())?);
    let harness = DesktopHarness::start_configured(
        world_with_booking(None),
        false,
        DesktopOptions {
            decisions_url: Some(relay.worker_url.clone()),
            billing_config: Some(gateway.config()?),
            connectors: Some((hosted_factory, fast_waits(), RULES)),
            ..Default::default()
        },
    )
    .await?;
    harness
        .state
        .billing
        .activate(Secret::new(LICENCE_KEY.to_string()), None)
        .await
        .map_err(|err| anyhow::anyhow!("{err:?}"))?;
    harness.state.sync_ultrafast_with_plan().await;
    Ok(harness)
}

#[tokio::test]
async fn hosted_catalog_drops_its_last_list_when_the_plan_ends_and_returns() -> anyhow::Result<()> {
    let fake = FakeComposio::start().await?;
    let relay = FakeRelay::start(
        fake.base_url.clone(),
        DEFAULT_KEY,
        signing_key().verifying_key(),
    )
    .await?;
    let gateway = FakeGateway::start().await?;
    let harness = start_on_plan(&fake, &relay, &gateway).await?;
    let mut configured_rx = harness.state.connectors.watch_configured();

    // On the plan, the list comes through the relay and matches the overview's state.
    let on_plan = retry_catalog_http(&harness).await?;
    assert_eq!(on_plan.setup, ConnectorsSetupState::Ready);
    assert_eq!(on_plan.connect, ConnectorConnectPolicy::Allowed);
    assert!(app_ids(&on_plan).contains(&"gmail"));
    assert!(relay.requests().iter().any(|r| {
        r.path.ends_with("/v1/connectors/toolkits")
            && r.api_key.is_none()
            && r.authorization
                .as_deref()
                .is_some_and(|value| value.starts_with("Bearer "))
    }));
    let overview = get_overview_http(&harness, Some("no-cache")).await?;
    assert_eq!(overview.setup, ConnectorsSetupState::Ready);

    // An outage under the same provider keeps its last ready list.
    relay.set_dark_mode(Some(DarkRelayMode::Unavailable));
    let outage = retry_catalog_http(&harness).await?;
    assert_eq!(outage.setup, ConnectorsSetupState::Unreachable);
    assert_eq!(outage.connect, ConnectorConnectPolicy::Allowed);
    assert_eq!(app_ids(&outage), app_ids(&on_plan));

    // The plan ends while the relay is still dark: nothing is set up, so nothing is listed
    // and connecting requires the plan.
    tokio::time::sleep(Duration::from_millis(5)).await;
    gateway.set_plan(None);
    let _ = harness.state.billing.scheduled_refresh().await;
    tokio::time::timeout(Duration::from_secs(2), configured_rx.wait_for(|val| !*val)).await??;
    let ended = retry_catalog_http(&harness).await?;
    assert_eq!(ended.setup, ConnectorsSetupState::NotSetUp);
    assert_eq!(ended.connect, ConnectorConnectPolicy::PlanRequired);
    assert!(ended.apps.is_empty());

    // The plan returns to a dark relay. The new provider has never answered, so the list read
    // before the plan ended must not stand in for it.
    tokio::time::sleep(Duration::from_millis(5)).await;
    gateway.set_plan(Some(FakeGateway::active_plan()));
    let _ = harness.state.billing.scheduled_refresh().await;
    tokio::time::timeout(Duration::from_secs(2), configured_rx.wait_for(|val| *val)).await??;
    let returned = retry_catalog_http(&harness).await?;
    assert_eq!(returned.setup, ConnectorsSetupState::Unreachable);
    assert_eq!(returned.connect, ConnectorConnectPolicy::Allowed);
    assert_eq!(app_ids(&returned), Vec::<&str>::new());

    relay.set_dark_mode(None);
    let recovered = retry_catalog_http(&harness).await?;
    assert_eq!(recovered.setup, ConnectorsSetupState::Ready);
    assert_eq!(recovered.connect, ConnectorConnectPolicy::Allowed);
    assert_eq!(app_ids(&recovered), app_ids(&on_plan));

    harness.shutdown().await;
    relay.shutdown().await;
    fake.shutdown().await;
    Ok(())
}

// =========================================================================
// 17. Hosted 401 paths keep licence refresh and retryable outage semantics
// =========================================================================

#[tokio::test]
async fn hosted_401_paths_keep_licence_refresh_and_retryable_outage() -> anyhow::Result<()> {
    let fake = FakeComposio::start().await?;
    let relay = FakeRelay::start(
        fake.base_url.clone(),
        DEFAULT_KEY,
        signing_key().verifying_key(),
    )
    .await?;
    let gateway = FakeGateway::start().await?;
    let harness = start_on_plan(&fake, &relay, &gateway).await?;

    // A. Spec-compliant relay contract: upstream provider 401 -> relay converts to
    //    503 connectors_unavailable + not_sent -> overview & catalog read unreachable,
    //    and "Try again" recovers cleanly once upstream recovers.
    fake.script_route(
        "GET /connected_accounts",
        ScriptedReply::Json {
            status: StatusCode::UNAUTHORIZED,
            body: json!({ "error": { "message": "worker key rejected upstream" } }),
        },
    );
    fake.script_route(
        "GET /toolkits",
        ScriptedReply::Json {
            status: StatusCode::UNAUTHORIZED,
            body: json!({ "error": { "message": "worker key rejected upstream" } }),
        },
    );
    let ov_upstream_401 = get_overview_http(&harness, Some("no-cache")).await?;
    assert_eq!(ov_upstream_401.setup, ConnectorsSetupState::Unreachable);
    assert_eq!(ov_upstream_401.hosted, ConnectorsHostedState::On);
    let cat_upstream_401 = retry_catalog_http(&harness).await?;
    assert_eq!(cat_upstream_401.setup, ConnectorsSetupState::Unreachable);

    let ov_recovered_a = get_overview_http(&harness, Some("no-cache")).await?;
    assert_eq!(ov_recovered_a.setup, ConnectorsSetupState::Ready);
    let cat_recovered_a = retry_catalog_http(&harness).await?;
    assert_eq!(cat_recovered_a.setup, ConnectorsSetupState::Ready);
    assert!(app_ids(&cat_recovered_a).contains(&"gmail"));

    // B. Defense-in-depth: even if a relay passes HTTP 401 through with `x-neo-delivery: relayed`,
    //    hosted setup stays retryable (`unreachable`) and "Try again" recovers both overview and
    //    catalog without restart.
    relay.script(
        "GET /connected_accounts",
        RelayScript::Relayed {
            status: StatusCode::UNAUTHORIZED,
            body: json!({ "error": { "message": "leaked upstream 401" } }),
        },
    );
    let ov_relayed_401 = get_overview_http(&harness, Some("no-cache")).await?;
    assert_eq!(ov_relayed_401.setup, ConnectorsSetupState::Unreachable);

    relay.script(
        "GET /toolkits",
        RelayScript::Relayed {
            status: StatusCode::UNAUTHORIZED,
            body: json!({ "error": { "message": "leaked upstream 401 on catalog" } }),
        },
    );
    relay.script(
        "GET /connected_accounts",
        RelayScript::Relayed {
            status: StatusCode::UNAUTHORIZED,
            body: json!({ "error": { "message": "leaked upstream 401 on catalog 401 check" } }),
        },
    );
    let cat_relayed_401 = retry_catalog_http(&harness).await?;
    assert_eq!(cat_relayed_401.setup, ConnectorsSetupState::Unreachable);

    let ov_recovered_b = get_overview_http(&harness, Some("no-cache")).await?;
    assert_eq!(ov_recovered_b.setup, ConnectorsSetupState::Ready);
    let cat_recovered_b = retry_catalog_http(&harness).await?;
    assert_eq!(cat_recovered_b.setup, ConnectorsSetupState::Ready);
    assert!(app_ids(&cat_recovered_b).contains(&"gmail"));

    // C. Spec-compliant relay `not_sent` + 401 still refreshes the licence once and recovers.
    tokio::time::sleep(Duration::from_millis(5)).await;
    let stale_bearer = harness
        .state
        .billing
        .signed_licence()
        .await
        .ok_or_else(|| anyhow::anyhow!("missing licence"))?
        .bearer();
    relay.reject_bearer(stale_bearer);
    let refreshes_before = gateway.count("POST", "/v1/licence/refresh");
    let ov_refreshed = get_overview_http(&harness, Some("no-cache")).await?;
    assert_eq!(ov_refreshed.setup, ConnectorsSetupState::Ready);
    assert_eq!(
        gateway.count("POST", "/v1/licence/refresh"),
        refreshes_before + 1
    );

    harness.shutdown().await;
    relay.shutdown().await;
    fake.shutdown().await;
    Ok(())
}

// =========================================================================
// 18. Cold relay outage never marks unverified legacy accounts connected;
//     recovery verifies hosted membership and preserves warm outage state
// =========================================================================

#[tokio::test]
async fn cold_outage_never_marks_legacy_accounts_connected_and_recovers_on_retry()
-> anyhow::Result<()> {
    let fake = FakeComposio::start().await?;
    let relay = FakeRelay::start(
        fake.base_url.clone(),
        DEFAULT_KEY,
        signing_key().verifying_key(),
    )
    .await?;
    let gateway = FakeGateway::start().await?;
    let harness = start_on_plan(&fake, &relay, &gateway).await?;

    let legacy_key_file = harness.state.config.browserclaw_dir.join("connectors.json");
    let legacy_key_bytes =
        br#"{"providerUserId":"usr_cold_outage","apiKey":"cmp_cold_outage_canary"}"#;
    std::fs::write(&legacy_key_file, legacy_key_bytes)?;

    let provider_user = derived_provider_user(&harness.state.billing).await?;
    let hosted_gmail = ProviderAccountId::new("ca_cold_hosted_gmail");
    fake.add_account(active_account(
        DEFAULT_PROJECT,
        &provider_user,
        hosted_gmail.as_str(),
        "gmail",
        "hosted@example.test",
    ));

    let hosted_local_id = AccountId::generate();
    let legacy_slack_id = AccountId::generate();
    let legacy_gmail_id = AccountId::generate();
    let removing_id = AccountId::generate();
    for (local_id, slug, label, ca, email, state) in [
        (
            &hosted_local_id,
            "gmail",
            "hosted",
            hosted_gmail.as_str(),
            "hosted@example.test",
            AccountRowState::Active,
        ),
        (
            &legacy_slack_id,
            "slack",
            "legacy-team",
            "ca_cold_legacy_slack",
            "legacy-slack@example.test",
            AccountRowState::Active,
        ),
        (
            &legacy_gmail_id,
            "gmail",
            "legacy-personal",
            "ca_cold_legacy_gmail",
            "legacy-gmail@example.test",
            AccountRowState::Active,
        ),
        (
            &removing_id,
            "googlecalendar",
            "leaving",
            "ca_cold_removing_cal",
            "leaving@example.test",
            AccountRowState::Removing,
        ),
    ] {
        harness
            .state
            .connectors
            .seed_account_for_test(AccountRow {
                id: local_id.as_str().to_string(),
                connector: slug.to_string(),
                label: label.to_string(),
                address: Some(email.to_string()),
                address_confirmed: true,
                provider_account_id: ca.to_string(),
                access: AccountAccess::ReadAndChange,
                state,
                needs_sign_in: false,
                created_ms: 1_764_772_200_000,
            })
            .await?;
    }

    let status_by_label = |ov: &ConnectorsOverview, label: &str| {
        ov.connectors
            .iter()
            .flat_map(|c| c.accounts.iter())
            .find(|a| a.label == label)
            .map(|a| (a.id.clone(), a.status))
    };

    // Cold outage before any provider account list succeeds: saved rows stay visible,
    // Removing stays Removing, and zero unverified rows may report Connected.
    relay.set_dark_mode(Some(DarkRelayMode::Unavailable));
    let cold = get_overview_http(&harness, Some("no-cache")).await?;
    assert_eq!(cold.setup, ConnectorsSetupState::Unreachable);
    assert_eq!(cold.hosted, ConnectorsHostedState::On);
    assert_eq!(
        status_by_label(&cold, "hosted"),
        Some((
            hosted_local_id.as_str().to_string(),
            ConnectorAccountStatus::Expired,
        ))
    );
    assert_eq!(
        status_by_label(&cold, "legacy-team"),
        Some((
            legacy_slack_id.as_str().to_string(),
            ConnectorAccountStatus::Expired,
        ))
    );
    assert_eq!(
        status_by_label(&cold, "legacy-personal"),
        Some((
            legacy_gmail_id.as_str().to_string(),
            ConnectorAccountStatus::Expired,
        ))
    );
    assert_eq!(
        status_by_label(&cold, "leaving"),
        Some((
            removing_id.as_str().to_string(),
            ConnectorAccountStatus::Removing,
        ))
    );

    // Recovery verifies positive hosted project membership: hosted becomes Connected while
    // legacy rows remain Expired with their original local account IDs preserved.
    relay.set_dark_mode(None);
    let recovered = get_overview_http(&harness, Some("no-cache")).await?;
    assert_eq!(recovered.setup, ConnectorsSetupState::Ready);
    assert_eq!(recovered.hosted, ConnectorsHostedState::On);
    assert_eq!(
        status_by_label(&recovered, "hosted"),
        Some((
            hosted_local_id.as_str().to_string(),
            ConnectorAccountStatus::Connected,
        ))
    );
    assert_eq!(
        status_by_label(&recovered, "legacy-team"),
        Some((
            legacy_slack_id.as_str().to_string(),
            ConnectorAccountStatus::Expired,
        ))
    );
    assert_eq!(
        status_by_label(&recovered, "legacy-personal"),
        Some((
            legacy_gmail_id.as_str().to_string(),
            ConnectorAccountStatus::Expired,
        ))
    );

    // Subsequent warm outage on the same provider preserves previously verified hosted
    // membership (Connected) while keeping legacy accounts Expired.
    relay.set_dark_mode(Some(DarkRelayMode::Paused));
    let warm_outage = get_overview_http(&harness, Some("no-cache")).await?;
    assert_eq!(warm_outage.setup, ConnectorsSetupState::Unreachable);
    assert_eq!(warm_outage.hosted, ConnectorsHostedState::On);
    assert_eq!(
        status_by_label(&warm_outage, "hosted"),
        Some((
            hosted_local_id.as_str().to_string(),
            ConnectorAccountStatus::Connected,
        ))
    );
    assert_eq!(
        status_by_label(&warm_outage, "legacy-team"),
        Some((
            legacy_slack_id.as_str().to_string(),
            ConnectorAccountStatus::Expired,
        ))
    );
    assert_eq!(
        status_by_label(&warm_outage, "legacy-personal"),
        Some((
            legacy_gmail_id.as_str().to_string(),
            ConnectorAccountStatus::Expired,
        ))
    );

    assert_eq!(std::fs::read(&legacy_key_file)?, legacy_key_bytes);

    harness.shutdown().await;
    relay.shutdown().await;
    fake.shutdown().await;
    Ok(())
}

// =========================================================================
// 19. Confirmed relay 503 and general `not_sent` refusals preserve `not_sent`
//     on MCP writes; uncertain (`unknown` / missing header) stays guarded
// =========================================================================

#[tokio::test]
async fn relay_503_and_general_not_sent_preserve_not_sent_on_mcp_writes_and_unknown_stays_guarded()
-> anyhow::Result<()> {
    let fake = FakeComposio::start().await?;
    add_mixed_flow_tools(&fake);
    let relay = FakeRelay::start(
        fake.base_url.clone(),
        DEFAULT_KEY,
        signing_key().verifying_key(),
    )
    .await?;
    let gateway = FakeGateway::start().await?;
    let harness = start_on_plan(&fake, &relay, &gateway).await?;

    let provider_user = derived_provider_user(&harness.state.billing).await?;
    let cal_id = ProviderAccountId::new("ca_503_cal");
    fake.add_account(active_account(
        DEFAULT_PROJECT,
        &provider_user,
        cal_id.as_str(),
        "googlecalendar",
        "work@example.test",
    ));
    harness
        .state
        .connectors
        .seed_account_for_test(AccountRow {
            id: AccountId::generate().into_inner(),
            connector: "googlecalendar".to_string(),
            label: "work".to_string(),
            address: Some("work@example.test".to_string()),
            address_confirmed: true,
            provider_account_id: cal_id.as_str().to_string(),
            access: AccountAccess::ReadAndChange,
            state: AccountRowState::Active,
            needs_sign_in: false,
            created_ms: 1_764_772_200_000,
        })
        .await?;

    let session = harness.connect("Relay 503 NotSent").await?;

    // Every confirmed `x-neo-delivery: not_sent` refusal (503 paused, 503 unavailable, and
    // general relay refusal) must report `delivery: "not_sent"`, `retryable: true`, release the
    // ledger attempt, send 0 upstream executes, and succeed once with the same key on recovery.
    for (case_name, status, body, key, expected_kind) in [
        (
            "503_paused",
            StatusCode::SERVICE_UNAVAILABLE,
            json!({ "code": "connectors_paused", "message": "Hosted connectors are paused for now." }),
            "relay-503-paused-1",
            "service_unavailable",
        ),
        (
            "503_unavailable",
            StatusCode::SERVICE_UNAVAILABLE,
            json!({ "code": "connectors_unavailable", "message": "Hosted connectors are unavailable right now." }),
            "relay-503-unavailable-1",
            "service_unavailable",
        ),
        (
            "general_not_sent",
            StatusCode::BAD_GATEWAY,
            json!({ "code": "relay_refused", "message": "Relay declined before forwarding." }),
            "relay-502-not-sent-1",
            "relay_refused",
        ),
    ] {
        let exec_before = fake.execute_count();
        relay.script(
            "POST /tool_router/session/*/execute",
            RelayScript::NotSent { status, body },
        );

        let refused = harness
            .run(
                &session,
                &format!(
                    r#"
                    try {{
                        return await neo.callConnector({{
                            action: 'GOOGLECALENDAR_CREATE_EVENT',
                            account: 'work',
                            input: {{ summary: '{case_name}', start_datetime: '2026-12-27T19:00:00' }},
                            key: '{key}'
                        }});
                    }} catch (err) {{
                        return {{ code: err.code, delivery: err.delivery, retryable: err.retryable, message: err.message }};
                    }}
                    "#
                ),
            )
            .await?;
        let val = DesktopHarness::run_json(&refused);
        assert_eq!(val["code"], "host_error", "{case_name}: {val}");
        assert_eq!(val["delivery"], "not_sent", "{case_name}: {val}");
        assert_eq!(val["retryable"], true, "{case_name}: {val}");
        let msg = val["message"].as_str().unwrap_or_default();
        assert!(msg.contains(expected_kind), "{case_name}: {msg}");
        assert_eq!(
            fake.execute_count(),
            exec_before,
            "{case_name}: confirmed not_sent must not forward upstream"
        );

        // Retrying the exact same idempotency key after service recovery succeeds once.
        let retry = harness
            .run(
                &session,
                &format!(
                    r#"
                    return await neo.callConnector({{
                        action: 'GOOGLECALENDAR_CREATE_EVENT',
                        account: 'work',
                        input: {{ summary: '{case_name}', start_datetime: '2026-12-27T19:00:00' }},
                        key: '{key}'
                    }});
                    "#
                ),
            )
            .await?;
        let retry_val = DesktopHarness::run_json(&retry);
        assert_eq!(retry_val["status"], "done", "{case_name}: {retry_val}");
        assert_eq!(fake.execute_count(), exec_before + 1, "{case_name}");

        // Repeating the same key again replays from the ledger without a second upstream write.
        let replay = harness
            .run(
                &session,
                &format!(
                    r#"
                    return await neo.callConnector({{
                        action: 'GOOGLECALENDAR_CREATE_EVENT',
                        account: 'work',
                        input: {{ summary: '{case_name}', start_datetime: '2026-12-27T19:00:00' }},
                        key: '{key}'
                    }});
                    "#
                ),
            )
            .await?;
        let replay_val = DesktopHarness::run_json(&replay);
        assert_eq!(
            replay_val["status"], "already_done",
            "{case_name}: {replay_val}"
        );
        assert_eq!(fake.execute_count(), exec_before + 1, "{case_name}");
    }

    // Uncertain 503 deliveries (`x-neo-delivery: unknown` and missing delivery header) stay
    // guarded: `delivery: "unknown"`, `retryable: false`, and plain retry returns `write_unresolved`.
    for (case_name, script, key) in [
        (
            "503_unknown_header",
            RelayScript::Unknown {
                status: StatusCode::SERVICE_UNAVAILABLE,
                body: json!({ "code": "connectors_unavailable", "message": "upstream timed out" }),
            },
            "relay-503-unknown-1",
        ),
        (
            "503_missing_header",
            RelayScript::MissingHeader {
                status: StatusCode::SERVICE_UNAVAILABLE,
                body: json!({ "code": "connectors_unavailable", "message": "proxy failed" }),
            },
            "relay-503-missing-1",
        ),
    ] {
        let exec_before = fake.execute_count();
        relay.script("POST /tool_router/session/*/execute", script);
        let uncertain = harness
            .run(
                &session,
                &format!(
                    r#"
                    try {{
                        return await neo.callConnector({{
                            action: 'GOOGLECALENDAR_CREATE_EVENT',
                            account: 'work',
                            input: {{ summary: '{case_name}', start_datetime: '2026-12-27T20:00:00' }},
                            key: '{key}'
                        }});
                    }} catch (err) {{
                        return {{ code: err.code, delivery: err.delivery, retryable: err.retryable }};
                    }}
                    "#
                ),
            )
            .await?;
        let raw = uncertain["content"][0]["text"].as_str().unwrap_or_default();
        let val: Value = serde_json::from_str(raw.lines().next().unwrap_or_default())?;
        assert_eq!(val["delivery"], "unknown", "{case_name}: {val}");
        assert_eq!(val["retryable"], false, "{case_name}: {val}");

        let plain_retry = harness
            .run(
                &session,
                &format!(
                    r#"
                    return await neo.callConnector({{
                        action: 'GOOGLECALENDAR_CREATE_EVENT',
                        account: 'work',
                        input: {{ summary: '{case_name}', start_datetime: '2026-12-27T20:00:00' }},
                        key: '{key}'
                    }});
                    "#
                ),
            )
            .await?;
        let plain_val = DesktopHarness::run_json(&plain_retry);
        assert_eq!(
            plain_val["status"], "write_unresolved",
            "{case_name}: {plain_val}"
        );
        assert_eq!(fake.execute_count(), exec_before, "{case_name}");
    }

    harness.shutdown().await;
    relay.shutdown().await;
    fake.shutdown().await;
    Ok(())
}
