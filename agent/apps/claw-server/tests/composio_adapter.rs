//! Acceptance and contract tests for the hosted relay `Composio` REST v3.1 adapter.
//!
//! Every test runs completely offline against local loopback stand-ins (`FakeGateway`,
//! `FakeRelay`, and `FakeComposio`) with synthetic `*@example.test` accounts and zero live
//! provider calls.

#[path = "support/fake_composio.rs"]
mod fake_composio;
#[path = "support/fake_gateway.rs"]
mod fake_gateway;
#[path = "support/fake_relay.rs"]
mod fake_relay;
#[path = "support/provider_contract.rs"]
mod provider_contract;

use axum::http::StatusCode;
use claw_server::{
    db::{
        Database,
        connectors::{AccountAccess, AccountRow, AccountRowState},
    },
    services::{
        billing::{Billing, Secret},
        connectors::{
            ActionHints, ActionSpec, COMPOSIO_CONSENT_HOST, COMPOSIO_FILE_HOST,
            COMPOSIO_PROVIDER_NAME, Call, Called, Composio, ComposioConfig, ConnectorError,
            Connectors, Deps, MAX_REPLY_BYTES, Provider, ProviderAccountId, ProviderAccountStatus,
            ProviderError, RULES, Refusal, RejectKind, Waits, composio_hosted_factory,
            default_hosted_provider_factory,
        },
    },
};
use fake_composio::{
    DEFAULT_KEY, DEFAULT_PROJECT, FakeAccount, FakeComposio, FakeFile, ScriptedReply,
};
use fake_gateway::{FakeGateway, KEY as LICENCE_KEY, signing_key};
use fake_relay::{FakeRelay, RelayScript};
use provider_contract::{ProviderContractFixture, run_provider_contract_suite};
use serde_json::json;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;
use tracing_subscriber::fmt::MakeWriter;
use url::Url;

fn active_account(user_id: &str, id: &str, toolkit: &str, email: &str) -> FakeAccount {
    FakeAccount {
        project_id: DEFAULT_PROJECT.to_string(),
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

fn gmail_profile_spec() -> ActionSpec {
    ActionSpec {
        action: "GMAIL_GET_PROFILE".to_string(),
        connector: "gmail".to_string(),
        title: "Get profile".to_string(),
        summary: "Read the authenticated Gmail mailbox profile.".to_string(),
        input_schema: json!({
            "type": "object",
            "properties": { "user_id": { "type": "string" } }
        }),
        hints: ActionHints {
            read_only: true,
            ..Default::default()
        },
    }
}

/// Shared log buffer for verifying that neither API keys nor planted OAuth tokens ever reach
/// tracing logs.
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

struct HostedStack {
    _dir: tempfile::TempDir,
    fake: FakeComposio,
    relay: FakeRelay,
    gateway: FakeGateway,
    billing: Billing,
    provider_user: String,
}

impl HostedStack {
    async fn start() -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let fake = FakeComposio::start().await?;
        let relay = FakeRelay::start(
            fake.base_url.clone(),
            DEFAULT_KEY,
            signing_key().verifying_key(),
        )
        .await?;
        let gateway = FakeGateway::start().await?;
        gateway.set_plan(Some(FakeGateway::active_plan()));
        let billing = Billing::open(
            Some(gateway.config()?),
            dir.path().to_path_buf(),
            CancellationToken::new(),
        )
        .await;
        billing
            .activate(Secret::new(LICENCE_KEY.to_string()), None)
            .await
            .map_err(|err| anyhow::anyhow!("activate failed: {err:?}"))?;
        // Ensure any subsequent licence refresh lands on a strictly newer millisecond timestamp.
        tokio::time::sleep(Duration::from_millis(5)).await;
        let bearer = billing
            .signed_licence()
            .await
            .ok_or_else(|| anyhow::anyhow!("missing signed licence"))?
            .bearer();
        let install_id = FakeRelay::install_id_from_bearer(&bearer)
            .ok_or_else(|| anyhow::anyhow!("missing installId in licence"))?;
        let provider_user = FakeRelay::provider_user_for_install(&install_id);
        Ok(Self {
            _dir: dir,
            fake,
            relay,
            gateway,
            billing,
            provider_user,
        })
    }

    fn config(&self) -> anyhow::Result<ComposioConfig> {
        self.relay.config(self.fake.server_origin.clone())
    }

    fn adapter(&self) -> anyhow::Result<Composio> {
        Ok(Composio::new_hosted(self.config()?, self.billing.clone())?)
    }

    fn connectors(
        &self,
        db: Database,
        waits: Waits,
        read_dirs: Vec<std::path::PathBuf>,
    ) -> anyhow::Result<Connectors> {
        Ok(Connectors::new(Deps {
            db,
            tabs: Arc::new(claw_server::services::connectors::FakePersonTabs::new()),
            billing: self.billing.clone(),
            rules: RULES,
            waits,
            hosted_provider_factory: Some(composio_hosted_factory(self.config()?)),
            cancel: CancellationToken::new(),
            read_dirs: Deps::static_read_dirs(read_dirs),
        }))
    }
}

// =========================================================================
// 1. Shared Provider port contract suite from ticket 02
// =========================================================================

#[tokio::test]
async fn provider_contract_suite_passes_against_composio_adapter() -> anyhow::Result<()> {
    let stack = HostedStack::start().await?;
    let user_id = stack.provider_user.as_str();

    let active_id = ProviderAccountId::new("ca_contract_active");
    let unprepared_id = ProviderAccountId::new("ca_contract_unprepared");
    let disabled_id = ProviderAccountId::new("ca_contract_disabled");

    stack.fake.add_account(active_account(
        user_id,
        active_id.as_str(),
        "gmail",
        "work@example.test",
    ));
    stack.fake.add_account(active_account(
        user_id,
        unprepared_id.as_str(),
        "gmail",
        "personal@example.test",
    ));
    let mut disabled = active_account(
        user_id,
        disabled_id.as_str(),
        "gmail",
        "disabled@example.test",
    );
    disabled.is_disabled = true;
    stack.fake.add_account(disabled);

    let expected_file_bytes = b"%PDF-1.4 composio-ticket-bytes".to_vec();
    stack.fake.register_file(
        "/projects/pr_test/ticket-42.pdf",
        FakeFile::Bytes {
            content_type: "application/pdf",
            bytes: expected_file_bytes.clone(),
        },
    );

    let rejected_relay = FakeRelay::start(
        stack.fake.base_url.clone(),
        DEFAULT_KEY,
        signing_key().verifying_key(),
    )
    .await?;
    rejected_relay.set_reject_all_bearers(true);

    let provider: Arc<dyn Provider> = Arc::new(stack.adapter()?);
    let rejected_key_provider: Arc<dyn Provider> = Arc::new(Composio::new_hosted(
        rejected_relay.config(stack.fake.server_origin.clone())?,
        stack.billing.clone(),
    )?);

    run_provider_contract_suite(ProviderContractFixture {
        provider,
        rejected_key_provider,
        connector: "gmail".to_string(),
        action_name: "GMAIL_FETCH_EMAILS".to_string(),
        action_input: json!({ "query": "subject:TEST-42", "max_results": 1 }),
        active_account: active_id,
        unprepared_account: unprepared_id,
        disabled_account: disabled_id,
        allowed_file_url: stack
            .fake
            .allowed_file_url("/projects/pr_test/ticket-42.pdf")?,
        expected_file_bytes,
        foreign_file_url: Url::parse("https://evil.example.test/projects/pr_test/ticket-42.pdf")?,
        insecure_file_url: Url::parse(&format!(
            "http://{COMPOSIO_FILE_HOST}/projects/pr_test/ticket-42.pdf"
        ))?,
    })
    .await?;

    assert_eq!(
        stack.fake.direct_execute_count(),
        0,
        "direct execute endpoint must never be called"
    );
    rejected_relay.shutdown().await;
    Ok(())
}

// =========================================================================
// 2. Hardened session creation body + Bearer auth (no client x-api-key)
// =========================================================================

#[tokio::test]
async fn session_created_with_explicit_selection_all_extras_off_and_bearer_auth()
-> anyhow::Result<()> {
    let stack = HostedStack::start().await?;
    let acc = ProviderAccountId::new("ca_work_1");
    stack.fake.add_account(active_account(
        &stack.provider_user,
        acc.as_str(),
        "gmail",
        "work@example.test",
    ));

    let adapter = stack.adapter()?;
    let _ = adapter.accounts().await?;
    adapter.prepare(std::slice::from_ref(&acc)).await?;

    assert_eq!(stack.fake.session_create_count(), 1);
    let relay_reqs = stack.relay.requests();
    let client_create = relay_reqs
        .iter()
        .find(|r| r.method == "POST" && r.path == "/v1/connectors/tool_router/session")
        .ok_or_else(|| anyhow::anyhow!("missing client POST /v1/connectors/tool_router/session"))?;
    assert!(
        client_create
            .authorization
            .as_deref()
            .is_some_and(|h| h.starts_with("Bearer ")),
        "relay request must carry Bearer auth: {client_create:?}"
    );
    assert!(
        client_create.api_key.is_none(),
        "hosted adapter must never send x-api-key"
    );
    let client_body: serde_json::Value = serde_json::from_str(&client_create.body)?;
    assert!(
        client_body.get("user_id").is_none(),
        "client must not send user_id; relay derives it from installId"
    );
    assert_eq!(client_body["instant"], json!(false));
    assert_eq!(client_body["manage_connections"]["enable"], json!(false));
    assert_eq!(client_body["workbench"]["enable"], json!(false));
    assert_eq!(
        client_body["workbench"]["enable_tool_execution"],
        json!(false)
    );
    assert_eq!(
        client_body["workbench"]["enable_proxy_execution"],
        json!(false)
    );
    assert_eq!(client_body["proxy_execute"]["enable"], json!(false));
    assert_eq!(client_body["execute"]["enable_multi_execute"], json!(false));
    assert_eq!(client_body["multi_account"]["enable"], json!(true));
    assert_eq!(
        client_body["multi_account"]["require_explicit_selection"],
        json!(true)
    );
    assert_eq!(
        client_body["multi_account"]["max_accounts_per_toolkit"],
        json!(10)
    );
    assert_eq!(
        client_body["connected_accounts"]["gmail"],
        json!([acc.as_str()])
    );

    let reqs = stack.fake.requests();
    let create_req = reqs
        .iter()
        .find(|r| r.method == "POST" && r.path == "/api/v3.1/tool_router/session")
        .ok_or_else(|| anyhow::anyhow!("missing POST /tool_router/session"))?;

    // Upstream receives the relay's key and derived provider user id.
    assert_eq!(create_req.api_key.as_deref(), Some(DEFAULT_KEY));

    let body = create_req
        .json_body()
        .ok_or_else(|| anyhow::anyhow!("session create body must be valid JSON"))?;
    assert_eq!(body["user_id"], json!(stack.provider_user));
    assert_eq!(body["instant"], json!(false));
    assert_eq!(body["manage_connections"]["enable"], json!(false));
    assert_eq!(body["workbench"]["enable"], json!(false));
    assert_eq!(body["workbench"]["enable_tool_execution"], json!(false));
    assert_eq!(body["workbench"]["enable_proxy_execution"], json!(false));
    assert_eq!(body["proxy_execute"]["enable"], json!(false));
    assert_eq!(body["execute"]["enable_multi_execute"], json!(false));
    assert_eq!(body["multi_account"]["enable"], json!(true));
    assert_eq!(
        body["multi_account"]["require_explicit_selection"],
        json!(true)
    );
    assert_eq!(body["multi_account"]["max_accounts_per_toolkit"], json!(10));
    assert_eq!(body["connected_accounts"]["gmail"], json!([acc.as_str()]));
    assert_eq!(stack.fake.direct_execute_count(), 0);
    Ok(())
}

// =========================================================================
// 3. `prepare` pinning, no-op repeat, changed patch, refusal, 401, session
//    gone recovery, unpinned link session, and no-managed-auth refusal
// =========================================================================

#[tokio::test]
async fn prepare_pin_diffing_session_gone_and_separate_unpinned_link_session() -> anyhow::Result<()>
{
    let stack = HostedStack::start().await?;
    let user_id = stack.provider_user.as_str();
    let acc_a = ProviderAccountId::new("ca_gmail_a");
    let acc_b = ProviderAccountId::new("ca_gmail_b");
    let acc_c = ProviderAccountId::new("ca_gcal_c");

    stack.fake.add_account(active_account(
        user_id,
        acc_a.as_str(),
        "gmail",
        "work@example.test",
    ));
    stack.fake.add_account(active_account(
        user_id,
        acc_b.as_str(),
        "gmail",
        "personal@example.test",
    ));
    stack.fake.add_account(active_account(
        user_id,
        acc_c.as_str(),
        "googlecalendar",
        "cal@example.test",
    ));

    let adapter = stack.adapter()?;
    let _ = adapter.accounts().await?;

    // First prepare creates the execution session with exact pins.
    adapter.prepare(std::slice::from_ref(&acc_a)).await?;
    assert_eq!(stack.fake.session_create_count(), 1);
    assert_eq!(stack.fake.session_patch_count(), 0);

    // Second prepare with the exact same set sends ZERO requests.
    let before = stack.fake.requests().len();
    adapter.prepare(std::slice::from_ref(&acc_a)).await?;
    assert_eq!(
        stack.fake.requests().len(),
        before,
        "repeated prepare with identical set must send no request"
    );

    // Changed set sends ONE PATCH with expected_config_version.
    let before_change = stack.fake.requests().len();
    adapter.prepare(&[acc_a.clone(), acc_c.clone()]).await?;
    assert_eq!(stack.fake.requests().len(), before_change + 1);
    assert_eq!(stack.fake.session_patch_count(), 1);

    let patch_req = stack
        .fake
        .requests()
        .into_iter()
        .find(|r| r.method == "PATCH" && r.path.starts_with("/api/v3.1/tool_router/session/"))
        .ok_or_else(|| anyhow::anyhow!("missing PATCH session"))?;
    let patch_body = patch_req
        .json_body()
        .ok_or_else(|| anyhow::anyhow!("patch body must be JSON"))?;
    assert_eq!(patch_body["expected_config_version"], json!(1));
    assert_eq!(
        patch_body["connected_accounts"]["gmail"],
        json!(["ca_gmail_a"])
    );
    assert_eq!(
        patch_body["connected_accounts"]["googlecalendar"],
        json!(["ca_gcal_c"])
    );

    // Links run on a second, unpinned session used only for links.
    let link = adapter.link("gmail", "opaque-alias-001").await?;
    assert_eq!(link.redirect_url.scheme(), "https");
    assert_eq!(link.redirect_url.host_str(), Some(COMPOSIO_CONSENT_HOST));
    assert_eq!(stack.fake.session_create_count(), 2);
    assert_eq!(stack.fake.link_count(), 1);

    let sessions = stack.fake.sessions();
    assert_eq!(sessions.len(), 2);
    let link_session = sessions
        .iter()
        .find(|s| s.pinned_accounts.is_none())
        .ok_or_else(|| anyhow::anyhow!("expected a separate unpinned link session"))?;
    let exec_session = sessions
        .iter()
        .find(|s| s.pinned_accounts.is_some())
        .ok_or_else(|| anyhow::anyhow!("expected a pinned execution session"))?;
    assert_ne!(link_session.session_id, exec_session.session_id);

    // Link request carried the opaque alias, and link session also has all extras off.
    assert_eq!(link_session.create_body["instant"], json!(false));
    assert_eq!(
        link_session.create_body["manage_connections"]["enable"],
        json!(false)
    );
    let link_req = stack
        .fake
        .requests()
        .into_iter()
        .find(|r| r.method == "POST" && r.path.ends_with("/link"))
        .ok_or_else(|| anyhow::anyhow!("missing /link request"))?;
    assert!(link_req.path.contains(&link_session.session_id));
    let link_body = link_req
        .json_body()
        .ok_or_else(|| anyhow::anyhow!("link body must be JSON"))?;
    assert_eq!(link_body["alias"], json!("opaque-alias-001"));
    assert_eq!(link_body["toolkit"], json!("gmail"));

    // A connector with no managed sign-in is refused as NoManagedAuth (and absent from catalog).
    let catalog = adapter.catalog(None).await?;
    assert!(
        !catalog.iter().any(|c| c.id == "custom_unmanaged"),
        "catalog must exclude connectors with no managed sign-in"
    );
    let no_managed = adapter.link("custom_unmanaged", "opaque-alias-002").await;
    assert!(
        matches!(
            no_managed,
            Err(ProviderError::RefusedBeforeRun {
                kind: RejectKind::NoManagedAuth,
                ..
            })
        ),
        "connector with no managed sign-in must map to NoManagedAuth, got {no_managed:?}"
    );

    // When the fake drops the session, `run` reports RefusedBeforeRun(SessionGone), forgets the
    // session, and the next `prepare` creates a brand new session.
    stack.fake.drop_all_sessions();
    let spec = gmail_fetch_spec();
    let gone = adapter.run(&acc_a, &spec, &json!({})).await;
    assert!(
        matches!(
            gone,
            Err(ProviderError::RefusedBeforeRun {
                kind: RejectKind::SessionGone,
                ..
            })
        ),
        "dropped session during run must report SessionGone, got {gone:?}"
    );

    // Next `run` without a fresh `prepare` fails locally with NotPrepared (0 requests).
    let exec_before = stack.fake.execute_count();
    let not_prepared = adapter.run(&acc_a, &spec, &json!({})).await;
    assert!(matches!(
        not_prepared,
        Err(ProviderError::RefusedBeforeRun {
            kind: RejectKind::NotPrepared,
            ..
        })
    ));
    assert_eq!(stack.fake.execute_count(), exec_before);

    // Next `prepare` creates a fresh execution session and `run` succeeds again.
    let creates_before = stack.fake.session_create_count();
    adapter.prepare(std::slice::from_ref(&acc_a)).await?;
    assert_eq!(stack.fake.session_create_count(), creates_before + 1);
    let ok = adapter.run(&acc_a, &spec, &json!({})).await?;
    assert_eq!(ok.as_value()["ok"], json!(true));

    // When the fake drops the session before a pin-changing `prepare`, `PATCH` reports
    // SessionGone, forgets the session, and the next `prepare` creates a fresh session.
    stack.fake.drop_all_sessions();
    let patch_gone = adapter.prepare(&[acc_a.clone(), acc_b.clone()]).await;
    assert!(
        matches!(
            patch_gone,
            Err(ProviderError::RefusedBeforeRun {
                kind: RejectKind::SessionGone,
                ..
            })
        ),
        "dropped session during prepare PATCH must report SessionGone, got {patch_gone:?}"
    );
    let creates_before_recreate = stack.fake.session_create_count();
    adapter.prepare(&[acc_a.clone(), acc_b.clone()]).await?;
    assert_eq!(
        stack.fake.session_create_count(),
        creates_before_recreate + 1
    );
    let ok_b = adapter.run(&acc_b, &spec, &json!({})).await?;
    assert_eq!(ok_b.as_value()["ok"], json!(true));

    assert_eq!(stack.fake.direct_execute_count(), 0);
    Ok(())
}

#[tokio::test]
async fn prepare_failure_and_401_stop_before_run() -> anyhow::Result<()> {
    let stack = HostedStack::start().await?;
    let user_id = stack.provider_user.as_str();
    let acc = ProviderAccountId::new("ca_gmail_1");
    stack.fake.add_account(active_account(
        user_id,
        acc.as_str(),
        "gmail",
        "work@example.test",
    ));

    // Case A: fake refuses session creation -> prepare fails and run is never reached.
    let adapter = stack.adapter()?;
    let _ = adapter.accounts().await?;
    stack.fake.script_route(
        "POST /tool_router/session",
        ScriptedReply::Json {
            status: StatusCode::FORBIDDEN,
            body: json!({
                "error": {
                    "message": "Session creation refused",
                    "code": 403,
                    "slug": "Forbidden",
                    "status": 403
                }
            }),
        },
    );
    let err = adapter.prepare(std::slice::from_ref(&acc)).await;
    assert!(matches!(
        err,
        Err(ProviderError::RefusedBeforeRun {
            kind: RejectKind::Permission,
            ..
        })
    ));
    assert_eq!(stack.fake.execute_count(), 0);

    // Also prove through the real `Connectors` module that a failed prepare never reaches `run`.
    let dir = tempfile::tempdir()?;
    let db = Database::open(dir.path().join("browserclaw.sqlite")).await?;
    let connectors = stack.connectors(
        db,
        Waits {
            account_list_ttl: Duration::ZERO,
            ..Waits::default()
        },
        vec![dir.path().join("Downloads")],
    )?;
    stack.fake.add_account(active_account(
        user_id,
        "ca_module_work",
        "gmail",
        "work@example.test",
    ));
    connectors
        .seed_account_for_test(AccountRow {
            id: "acc_module_work".to_string(),
            connector: "gmail".to_string(),
            label: "work".to_string(),
            address: Some("work@example.test".to_string()),
            address_confirmed: true,
            provider_account_id: "ca_module_work".to_string(),
            access: AccountAccess::ReadAndChange,
            state: AccountRowState::Active,
            needs_sign_in: false,
            created_ms: 1_700_000_000_000,
        })
        .await?;
    stack.fake.script_route(
        "POST /tool_router/session",
        ScriptedReply::Json {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            body: json!({ "error": { "message": "upstream boom", "code": 500, "slug": "Internal", "status": 500 } }),
        },
    );
    let call_res = connectors
        .call(
            Call {
                action: "GMAIL_FETCH_EMAILS".to_string(),
                account: "work".to_string(),
                input: json!({ "query": "test" }),
                key: None,
                after_check: false,
            },
            || Ok(()),
        )
        .await;
    assert!(matches!(
        call_res,
        Err(ConnectorError::Refused {
            kind: Refusal::PrepareFailed,
            ..
        })
    ));
    assert_eq!(
        stack.fake.execute_count(),
        0,
        "run must never be reached when prepare fails"
    );

    // Case B: relayed 401 from `prepare` is reported as `ProviderError::Unauthorized`.
    stack.relay.script(
        "POST /tool_router/session",
        RelayScript::Relayed {
            status: StatusCode::UNAUTHORIZED,
            body: json!({ "error": { "message": "Unauthorized", "code": 401, "slug": "Unauthorized", "status": 401 } }),
        },
    );
    let unauth = adapter.prepare(std::slice::from_ref(&acc)).await;
    assert_eq!(unauth, Err(ProviderError::Unauthorized));
    assert_eq!(stack.fake.execute_count(), 0);

    // Case C: upstream 401 is translated by the relay to `503 connectors_unavailable` (`not_sent`).
    stack.fake.script_route(
        "POST /tool_router/session",
        ScriptedReply::Json {
            status: StatusCode::UNAUTHORIZED,
            body: json!({ "error": { "message": "Invalid upstream key", "code": 401, "slug": "Unauthorized", "status": 401 } }),
        },
    );
    let upstream_unauth = adapter.prepare(std::slice::from_ref(&acc)).await;
    assert!(
        matches!(
            upstream_unauth,
            Err(ProviderError::RelayRefusedBeforeSend {
                kind: RejectKind::ServiceUnavailable,
                ..
            })
        ),
        "upstream 401 translated to relay 503 not_sent must preserve RelayRefusedBeforeSend(ServiceUnavailable), got {upstream_unauth:?}"
    );
    assert_eq!(stack.fake.execute_count(), 0);
    Ok(())
}

// =========================================================================
// 4. `run` sends exactly one request, no session/pin requests, passes
//    account ID, refuses unpinned account and `instant_account`
// =========================================================================

#[tokio::test]
async fn run_sends_exactly_one_execute_request_and_enforces_pins_and_instant_account()
-> anyhow::Result<()> {
    let stack = HostedStack::start().await?;
    let user_id = stack.provider_user.as_str();
    let pinned_id = ProviderAccountId::new("ca_pinned_1");
    let unpinned_id = ProviderAccountId::new("ca_unpinned_2");

    stack.fake.add_account(active_account(
        user_id,
        pinned_id.as_str(),
        "gmail",
        "work@example.test",
    ));
    stack.fake.add_account(active_account(
        user_id,
        unpinned_id.as_str(),
        "gmail",
        "personal@example.test",
    ));

    let adapter = stack.adapter()?;
    let _ = adapter.accounts().await?;
    adapter.prepare(std::slice::from_ref(&pinned_id)).await?;
    stack.fake.clear_requests();
    stack.relay.clear_requests();

    // `run` sends EXACTLY ONE request (execute), ZERO session creates, ZERO patches.
    let spec = gmail_fetch_spec();
    let res = adapter
        .run(&pinned_id, &spec, &json!({ "query": "from:theater" }))
        .await?;
    assert_eq!(res.as_value()["ok"], json!(true));
    assert_eq!(stack.relay.requests().len(), 1);
    assert!(stack.relay.requests()[0].api_key.is_none());
    assert_eq!(stack.fake.requests().len(), 1);
    assert_eq!(stack.fake.execute_count(), 1);
    assert_eq!(stack.fake.session_create_count(), 0);
    assert_eq!(stack.fake.session_patch_count(), 0);
    assert_eq!(stack.fake.direct_execute_count(), 0);

    // Execute body carries the provider account ID.
    let exec_body = stack
        .fake
        .requests()
        .into_iter()
        .next()
        .and_then(|r| r.json_body())
        .ok_or_else(|| anyhow::anyhow!("missing execute body"))?;
    assert_eq!(exec_body["account"], json!(pinned_id.as_str()));
    assert_eq!(exec_body["tool_slug"], json!("GMAIL_FETCH_EMAILS"));

    // Account outside pins is refused by the fake and mapped to RefusedBeforeRun.
    stack.fake.clear_requests();
    let outside = adapter.run(&unpinned_id, &spec, &json!({})).await;
    assert!(
        matches!(outside, Err(ProviderError::RefusedBeforeRun { .. })),
        "account outside pins must be refused before running, got {outside:?}"
    );
    assert_eq!(stack.fake.execute_count(), 1);
    assert_eq!(stack.fake.session_create_count(), 0);
    assert_eq!(stack.fake.session_patch_count(), 0);

    // Reserved `instant_account` is refused locally BEFORE any request leaves.
    stack.fake.clear_requests();
    stack.relay.clear_requests();
    let instant = adapter
        .run(
            &ProviderAccountId::new("instant_account"),
            &spec,
            &json!({}),
        )
        .await;
    assert!(matches!(
        instant,
        Err(ProviderError::RefusedBeforeRun {
            kind: RejectKind::BadInput,
            ..
        })
    ));
    assert_eq!(
        stack.relay.requests().len(),
        0,
        "instant_account must be refused before any network request"
    );
    assert_eq!(stack.fake.requests().len(), 0);
    Ok(())
}

// =========================================================================
// 5. Address read: temporarily pin new account, succeed, then drop pin
// =========================================================================

#[tokio::test]
async fn address_read_temporarily_pins_new_account_then_drops_it() -> anyhow::Result<()> {
    let stack = HostedStack::start().await?;
    let user_id = stack.provider_user.as_str();
    let connected_id = ProviderAccountId::new("ca_connected_work");
    stack.fake.add_account(active_account(
        user_id,
        connected_id.as_str(),
        "gmail",
        "work@example.test",
    ));

    let adapter = stack.adapter()?;
    let _ = adapter.accounts().await?;
    adapter.prepare(std::slice::from_ref(&connected_id)).await?;

    // Start link for a new account and mark it ACTIVE with a profile email on the fake.
    let link = adapter.link("gmail", "opaque-new-account").await?;
    let new_id = link.pending_account_id.clone();
    stack.fake.set_account_status(new_id.as_str(), "ACTIVE");
    {
        let mut state = stack.fake.state();
        if let Some(acc) = state.accounts.iter_mut().find(|a| a.id == new_id.as_str()) {
            acc.profile_email = Some("fresh@example.test".to_string());
        }
    }

    // Prepare with connected accounts PLUS the new account -> address read succeeds.
    adapter
        .prepare(&[connected_id.clone(), new_id.clone()])
        .await?;
    let profile = adapter
        .run(&new_id, &gmail_profile_spec(), &json!({ "user_id": "me" }))
        .await?;
    assert_eq!(
        profile.as_value()["emailAddress"],
        json!("fresh@example.test")
    );

    // Next prepare with connected accounts ONLY -> pins no longer hold `new_id`.
    adapter.prepare(std::slice::from_ref(&connected_id)).await?;
    let rejected = adapter
        .run(&new_id, &gmail_profile_spec(), &json!({ "user_id": "me" }))
        .await;
    assert!(
        matches!(rejected, Err(ProviderError::RefusedBeforeRun { .. })),
        "dropped account must be refused after next prepare, got {rejected:?}"
    );
    Ok(())
}

// =========================================================================
// 6. Search hydration (including `hasFullSchema: false`) & connector filter
// =========================================================================

#[tokio::test]
async fn search_hydrates_schemas_and_hints_in_one_request_and_connector_filter_uses_tools_listing()
-> anyhow::Result<()> {
    let stack = HostedStack::start().await?;
    let adapter = stack.adapter()?;

    // Cross-app search (`connector: None`): GMAIL_FETCH_EMAILS & GOOGLECALENDAR_CREATE_EVENT
    // both have `search_has_full_schema = false` on the fake, so session search omits their
    // `input_schema` and omits `tags`. The adapter must hydrate them in ONE `GET /tools?tool_slugs=...`.
    let results = adapter.search("gmail calendar", None, 5).await?;
    assert_eq!(stack.fake.session_search_count(), 1);
    assert_eq!(
        stack.fake.tools_list_count(),
        1,
        "cross-app search must hydrate all returned slugs in exactly one GET /tools call"
    );

    let fetch = results
        .iter()
        .find(|s| s.action == "GMAIL_FETCH_EMAILS")
        .ok_or_else(|| anyhow::anyhow!("GMAIL_FETCH_EMAILS missing"))?;
    assert!(fetch.input_schema.get("properties").is_some());
    assert!(fetch.hints.read_only);
    assert!(!fetch.hints.has_change_hint());

    let create = results
        .iter()
        .find(|s| s.action == "GOOGLECALENDAR_CREATE_EVENT")
        .ok_or_else(|| anyhow::anyhow!("GOOGLECALENDAR_CREATE_EVENT missing"))?;
    assert!(create.input_schema.get("required").is_some());
    assert!(create.hints.create);

    // Connector-scoped search uses `GET /tools?toolkit_slug=...&query=...` directly (no session search).
    stack.fake.clear_requests();
    let scoped = adapter.search("event", Some("googlecalendar"), 5).await?;
    assert_eq!(stack.fake.session_search_count(), 0);
    assert_eq!(stack.fake.tools_list_count(), 1);
    assert!(!scoped.is_empty());
    assert!(scoped.iter().all(|s| s.connector == "googlecalendar"));

    let list_req = stack
        .fake
        .requests()
        .into_iter()
        .find(|r| r.method == "GET" && r.path == "/api/v3.1/tools")
        .ok_or_else(|| anyhow::anyhow!("missing GET /tools"))?;
    let query = list_req.query.unwrap_or_default();
    assert!(
        query.contains("toolkit_slug=googlecalendar"),
        "query={query}"
    );
    assert!(query.contains("query=event"), "query={query}");
    Ok(())
}

// =========================================================================
// 7. Accounts: user filtering, pagination, disabled flags, token dropping
// =========================================================================

#[tokio::test]
async fn accounts_paginates_filters_user_marks_disabled_and_drops_tokens() -> anyhow::Result<()> {
    let stack = HostedStack::start().await?;
    stack.fake.set_accounts_page_size(2);
    let user_a = stack.provider_user.as_str();
    let user_b = "usr_accounts_b";

    let token_canary = "ya29.planted-secret-oauth-token-canary-98765";

    let mut a1 = active_account(user_a, "ca_a1", "gmail", "work@example.test");
    a1.planted_tokens
        .insert("access_token".to_string(), token_canary.to_string());
    a1.planted_tokens
        .insert("refresh_token".to_string(), format!("ref_{token_canary}"));
    stack.fake.add_account(a1);

    // Active but account itself is disabled.
    let mut a2 = active_account(user_a, "ca_a2", "gmail", "disabled-acc@example.test");
    a2.is_disabled = true;
    stack.fake.add_account(a2);

    // Active but auth_config is disabled.
    let mut a3 = active_account(
        user_a,
        "ca_a3",
        "googlecalendar",
        "disabled-cfg@example.test",
    );
    a3.auth_config_disabled = true;
    stack.fake.add_account(a3);

    // Fourth and fifth accounts to exercise 3 pages (page size 2).
    stack.fake.add_account(active_account(
        user_a,
        "ca_a4",
        "slack",
        "team@example.test",
    ));
    stack.fake.add_account(active_account(
        user_a,
        "ca_a5",
        "gmail",
        "extra@example.test",
    ));

    // Foreign user's account must never be returned.
    stack.fake.add_account(active_account(
        user_b,
        "ca_other_user",
        "gmail",
        "other@example.test",
    ));

    let logs = LogBuffer::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(logs.clone())
        .with_ansi(false)
        .with_max_level(tracing::Level::TRACE)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let adapter = stack.adapter()?;
    let accounts = adapter.accounts().await?;

    // 5 accounts at page_size=2 -> 3 paginated requests.
    assert_eq!(stack.fake.accounts_count(), 3);
    assert_eq!(accounts.len(), 5);
    assert!(!accounts.iter().any(|a| a.id.as_str() == "ca_other_user"));

    let by_id = |id: &str| accounts.iter().find(|a| a.id.as_str() == id);
    let r1 = by_id("ca_a1").ok_or_else(|| anyhow::anyhow!("missing ca_a1"))?;
    assert_eq!(r1.status, ProviderAccountStatus::Active);
    assert!(!r1.disabled);
    assert!(r1.is_usable());
    assert_eq!(r1.display.as_deref(), Some("work@example.test"));

    let r2 = by_id("ca_a2").ok_or_else(|| anyhow::anyhow!("missing ca_a2"))?;
    assert_eq!(r2.status, ProviderAccountStatus::Active);
    assert!(r2.disabled);
    assert!(!r2.is_usable());

    let r3 = by_id("ca_a3").ok_or_else(|| anyhow::anyhow!("missing ca_a3"))?;
    assert_eq!(r3.status, ProviderAccountStatus::Active);
    assert!(r3.disabled);
    assert!(!r3.is_usable());

    // Planted token canary must appear in NO returned value and in NO log line.
    let returned_debug = format!("{accounts:?}");
    assert!(!returned_debug.contains(token_canary));
    assert!(!logs.text().contains(token_canary));
    Ok(())
}

// =========================================================================
// 8. Complete error mapping matrix + single-send proof under every failure
// =========================================================================

#[tokio::test]
async fn execute_error_mapping_and_single_send_under_every_failure() -> anyhow::Result<()> {
    let stack = HostedStack::start().await?;
    let user_id = stack.provider_user.as_str();
    let acc = ProviderAccountId::new("ca_matrix_1");
    stack.fake.add_account(active_account(
        user_id,
        acc.as_str(),
        "gmail",
        "work@example.test",
    ));

    let mut cfg = stack.config()?;
    cfg.run_timeout = Duration::from_millis(120);
    let adapter = Composio::new_hosted(cfg, stack.billing.clone())?;
    let _ = adapter.accounts().await?;
    adapter.prepare(std::slice::from_ref(&acc)).await?;
    let spec = gmail_fetch_spec();

    // A. Non-2xx refusals before running: 400, 402, 403, 404, 410, 413, 422, 429.
    let refusal_cases: &[(StatusCode, RejectKind)] = &[
        (StatusCode::BAD_REQUEST, RejectKind::BadInput),
        (StatusCode::PAYMENT_REQUIRED, RejectKind::UsageLimit),
        (StatusCode::FORBIDDEN, RejectKind::Permission),
        (StatusCode::NOT_FOUND, RejectKind::NotFound),
        (StatusCode::GONE, RejectKind::Retired),
        (StatusCode::PAYLOAD_TOO_LARGE, RejectKind::TooLarge),
        (StatusCode::UNPROCESSABLE_ENTITY, RejectKind::AccountState),
        (StatusCode::TOO_MANY_REQUESTS, RejectKind::RateLimit),
    ];
    for &(status, expected_kind) in refusal_cases {
        let before = stack.fake.execute_count();
        stack.fake.script_execute(ScriptedReply::Json {
            status,
            body: json!({
                "error": {
                    "message": format!("refused with {}", status.as_u16()),
                    "code": status.as_u16(),
                    "slug": "ProviderRefusal",
                    "status": status.as_u16(),
                }
            }),
        });
        let res = adapter.run(&acc, &spec, &json!({})).await;
        assert!(
            matches!(
                res,
                Err(ProviderError::RefusedBeforeRun { kind, .. }) if kind == expected_kind
            ),
            "HTTP {} must map to RefusedBeforeRun({expected_kind:?}), got {res:?}",
            status.as_u16()
        );
        assert_eq!(
            stack.fake.execute_count(),
            before + 1,
            "run must send exactly once on HTTP {}",
            status.as_u16()
        );
    }

    // B. Relayed 401 -> Unauthorized (sent once); upstream 401 -> relay 503 not_sent ->
    //    RelayRefusedBeforeSend(ServiceUnavailable).
    {
        let relay_before = stack.relay.requests().len();
        stack.relay.script(
            "POST /tool_router/session/*/execute",
            RelayScript::Relayed {
                status: StatusCode::UNAUTHORIZED,
                body: json!({ "error": { "message": "Unauthorized", "code": 401, "slug": "Unauthorized", "status": 401 } }),
            },
        );
        assert_eq!(
            adapter.run(&acc, &spec, &json!({})).await,
            Err(ProviderError::Unauthorized)
        );
        assert_eq!(stack.relay.requests().len(), relay_before + 1);

        let fake_before = stack.fake.execute_count();
        stack.fake.script_execute(ScriptedReply::Json {
            status: StatusCode::UNAUTHORIZED,
            body: json!({ "error": { "message": "Unauthorized", "code": 401, "slug": "Unauthorized", "status": 401 } }),
        });
        assert!(matches!(
            adapter.run(&acc, &spec, &json!({})).await,
            Err(ProviderError::RelayRefusedBeforeSend {
                kind: RejectKind::ServiceUnavailable,
                ..
            })
        ));
        assert_eq!(stack.fake.execute_count(), fake_before + 1);
    }

    // C. Unclear cases (every single one must send exactly once and map to `Unclear`):
    //    - HTTP 200 `failed` (with error, and with null error)
    //    - HTTP 200 `completed` with `data.successful: false` and `data.successfull: false`
    //    - HTTP 200 `blocked` with `log_id` AND without `log_id`
    //    - HTTP 200 `input_required`
    //    - HTTP 200 unknown `result_type`
    //    - HTTP 200 unreadable body
    //    - HTTP 408, 500, 502, 503
    //    - timeout
    //    - dropped connection mid-body
    let unclear_cases: Vec<(&str, ScriptedReply)> = vec![
        (
            "200 failed with error",
            ScriptedReply::Json {
                status: StatusCode::OK,
                body: json!({
                    "result_type": "failed",
                    "data": {},
                    "error": "upstream failed",
                    "log_id": "log_fail_1"
                }),
            },
        ),
        (
            "200 failed with null error",
            ScriptedReply::Json {
                status: StatusCode::OK,
                body: json!({
                    "result_type": "failed",
                    "data": {},
                    "error": null,
                    "log_id": "log_fail_2"
                }),
            },
        ),
        (
            "200 completed with data.successful=false",
            ScriptedReply::Json {
                status: StatusCode::OK,
                body: json!({
                    "result_type": "completed",
                    "data": { "successful": false, "error": "quota exceeded" },
                    "error": null,
                    "log_id": "log_inband_1"
                }),
            },
        ),
        (
            "200 completed with data.successfull=false",
            ScriptedReply::Json {
                status: StatusCode::OK,
                body: json!({
                    "result_type": "completed",
                    "data": { "successfull": false, "error": "bad upstream payload" },
                    "error": null,
                    "log_id": "log_inband_2"
                }),
            },
        ),
        (
            "200 blocked WITH log_id",
            ScriptedReply::Json {
                status: StatusCode::OK,
                body: json!({
                    "result_type": "blocked",
                    "reason": "policy",
                    "message": "blocked by post-hook",
                    "log_id": "log_blocked_1"
                }),
            },
        ),
        (
            "200 blocked WITHOUT log_id",
            ScriptedReply::Json {
                status: StatusCode::OK,
                body: json!({
                    "result_type": "blocked",
                    "reason": "policy",
                    "message": "blocked without log_id"
                }),
            },
        ),
        (
            "200 input_required",
            ScriptedReply::Json {
                status: StatusCode::OK,
                body: json!({
                    "result_type": "input_required",
                    "input_requests": { "elicit_1": { "message": "Approve?" } },
                    "request_state": "opaque_state"
                }),
            },
        ),
        (
            "200 unknown result_type",
            ScriptedReply::Json {
                status: StatusCode::OK,
                body: json!({
                    "result_type": "queued_async",
                    "data": {}
                }),
            },
        ),
        (
            "200 unreadable body",
            ScriptedReply::Raw {
                status: StatusCode::OK,
                content_type: "application/json",
                body: b"<<<not valid json>>>".to_vec(),
            },
        ),
        (
            "408 request timeout",
            ScriptedReply::Json {
                status: StatusCode::REQUEST_TIMEOUT,
                body: json!({ "error": { "message": "timeout", "code": 408, "slug": "Timeout", "status": 408 } }),
            },
        ),
        (
            "500 internal server error",
            ScriptedReply::Json {
                status: StatusCode::INTERNAL_SERVER_ERROR,
                body: json!({ "error": { "message": "boom", "code": 500, "slug": "Internal", "status": 500 } }),
            },
        ),
        (
            "502 bad gateway",
            ScriptedReply::Raw {
                status: StatusCode::BAD_GATEWAY,
                content_type: "text/html",
                body: b"<html>Bad Gateway</html>".to_vec(),
            },
        ),
        (
            "503 service unavailable",
            ScriptedReply::Json {
                status: StatusCode::SERVICE_UNAVAILABLE,
                body: json!({ "error": { "message": "down", "code": 503, "slug": "Unavailable", "status": 503 } }),
            },
        ),
        (
            "timeout",
            ScriptedReply::Delay {
                duration: Duration::from_millis(350),
                then: Box::new(ScriptedReply::Json {
                    status: StatusCode::OK,
                    body: json!({ "result_type": "completed", "data": {}, "error": null, "log_id": "late" }),
                }),
            },
        ),
        ("dropped connection mid-body", ScriptedReply::DropMidBody),
    ];

    for (label, reply) in unclear_cases {
        let before = stack.fake.execute_count();
        stack.fake.script_execute(reply);
        let res = adapter.run(&acc, &spec, &json!({})).await;
        assert!(
            matches!(res, Err(ProviderError::Unclear(_))),
            "case '{label}' must map to Unclear, got {res:?}"
        );
        assert_eq!(
            stack.fake.execute_count(),
            before + 1,
            "run must send exactly once for '{label}'"
        );
    }

    // D. Reply over 1 MB -> ReplyTooLarge (sent once), and design 7.8 behavior through Connectors.
    {
        let before = stack.fake.execute_count();
        let big_payload = "x".repeat(MAX_REPLY_BYTES + 1024);
        stack.fake.script_execute(ScriptedReply::Json {
            status: StatusCode::OK,
            body: json!({
                "result_type": "completed",
                "data": { "blob": big_payload },
                "error": null,
                "log_id": "log_big"
            }),
        });
        let res = adapter.run(&acc, &spec, &json!({})).await;
        assert!(
            matches!(res, Err(ProviderError::ReplyTooLarge { .. })),
            "reply over 1 MB must return ReplyTooLarge, got {res:?}"
        );
        assert_eq!(stack.fake.execute_count(), before + 1);
    }

    // E. Refused TCP connection to relay after prepare -> NotSent.
    stack.relay.shutdown().await;
    let refused = adapter.run(&acc, &spec, &json!({})).await;
    assert!(
        matches!(refused, Err(ProviderError::NotSent(_))),
        "refused connection must map to NotSent, got {refused:?}"
    );
    Ok(())
}

#[tokio::test]
async fn dropped_connection_before_response_headers_maps_to_unclear_and_sends_once()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let gateway = FakeGateway::start().await?;
    gateway.set_plan(Some(FakeGateway::active_plan()));
    let billing = Billing::open(
        Some(gateway.config()?),
        dir.path().to_path_buf(),
        CancellationToken::new(),
    )
    .await;
    billing
        .activate(Secret::new(LICENCE_KEY.to_string()), None)
        .await
        .map_err(|err| anyhow::anyhow!("activate failed: {err:?}"))?;

    // Raw TCP server acting as the relay: handles session create on connection 1 (with
    // `x-neo-delivery: relayed`) and accepts+reads+closes without replying on connection 2
    // (`run`), proving post-send connection drops are Unclear.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let execute_hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let hits_clone = execute_hits.clone();

    let server = tokio::spawn(async move {
        // Connection 1: POST /v1/connectors/tool_router/session -> 200 OK
        if let Ok((mut stream, _)) = listener.accept().await {
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf).await;
            let body = r#"{"session_id":"trs_drop","config_version":1}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nx-neo-delivery: relayed\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = tokio::io::AsyncWriteExt::write_all(&mut stream, resp.as_bytes()).await;
        }
        // Connection 2: POST /v1/connectors/tool_router/session/trs_drop/execute -> read request then drop!
        if let Ok((mut stream, _)) = listener.accept().await {
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf).await;
            hits_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            drop(stream);
        }
    });

    let worker_url = Url::parse(&format!("http://{addr}"))?;
    let cfg = ComposioConfig::for_relay(&worker_url)
        .ok_or_else(|| anyhow::anyhow!("for_relay failed"))?;
    let adapter = Composio::new_hosted(cfg, billing)?;
    // `prepare(&[])` creates the session without calling `accounts()`.
    adapter.prepare(&[]).await?;

    let res = adapter
        .run(
            &ProviderAccountId::new("ca_any"),
            &gmail_fetch_spec(),
            &json!({}),
        )
        .await;
    let _ = server.await;

    assert!(
        matches!(res, Err(ProviderError::Unclear(_))),
        "dropped connection after send must map to Unclear, got {res:?}"
    );
    assert_eq!(
        execute_hits.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "dropped connection must not be retried"
    );
    Ok(())
}

#[tokio::test]
async fn oversize_reply_handled_per_design_7_8_through_connectors_module() -> anyhow::Result<()> {
    let stack = HostedStack::start().await?;
    let dir = tempfile::tempdir()?;
    let db = Database::open(dir.path().join("browserclaw.sqlite")).await?;
    let connectors = stack.connectors(
        db,
        Waits {
            account_list_ttl: Duration::ZERO,
            ..Waits::default()
        },
        vec![dir.path().join("Downloads")],
    )?;
    let uid = stack.provider_user.as_str();
    stack.fake.add_account(active_account(
        uid,
        "ca_big_gmail",
        "gmail",
        "work@example.test",
    ));
    stack.fake.add_account(active_account(
        uid,
        "ca_big_gcal",
        "googlecalendar",
        "work@example.test",
    ));
    connectors
        .seed_account_for_test(AccountRow {
            id: "acc_big_gmail".to_string(),
            connector: "gmail".to_string(),
            label: "work".to_string(),
            address: Some("work@example.test".to_string()),
            address_confirmed: true,
            provider_account_id: "ca_big_gmail".to_string(),
            access: AccountAccess::ReadAndChange,
            state: AccountRowState::Active,
            needs_sign_in: false,
            created_ms: 1_700_000_000_000,
        })
        .await?;
    connectors
        .seed_account_for_test(AccountRow {
            id: "acc_big_gcal".to_string(),
            connector: "googlecalendar".to_string(),
            label: "work".to_string(),
            address: Some("work@example.test".to_string()),
            address_confirmed: true,
            provider_account_id: "ca_big_gcal".to_string(),
            access: AccountAccess::ReadAndChange,
            state: AccountRowState::Active,
            needs_sign_in: false,
            created_ms: 1_700_000_000_000,
        })
        .await?;

    // Reviewed read over 1 MB -> Refusal::ReplyTooLarge.
    let huge = "a".repeat(MAX_REPLY_BYTES + 2048);
    stack.fake.script_execute(ScriptedReply::Json {
        status: StatusCode::OK,
        body: json!({ "result_type": "completed", "data": { "body": huge }, "error": null, "log_id": "log_1" }),
    });
    let read_res = connectors
        .call(
            Call {
                action: "GMAIL_FETCH_EMAILS".to_string(),
                account: "work".to_string(),
                input: json!({ "query": "all" }),
                key: None,
                after_check: false,
            },
            || Ok(()),
        )
        .await;
    assert!(matches!(
        read_res,
        Err(ConnectorError::Refused {
            kind: Refusal::ReplyTooLarge,
            ..
        })
    ));

    // Change over 1 MB -> Done { data: None }.
    stack.fake.script_execute(ScriptedReply::Json {
        status: StatusCode::OK,
        body: json!({ "result_type": "completed", "data": { "body": huge }, "error": null, "log_id": "log_2" }),
    });
    let change_res = connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "work".to_string(),
                input: json!({
                    "summary": "Big reply event",
                    "start_datetime": "2026-12-27T19:00:00",
                    "timezone": "America/Los_Angeles",
                    "create_meeting_room": false,
                    "send_updates": "none"
                }),
                key: Some("big-reply-1".to_string()),
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    assert_eq!(
        change_res,
        Called::Done {
            data: None,
            note: None
        }
    );
    Ok(())
}

// =========================================================================
// 9. Consent URL validation & `fetch_file` host/scheme/redirect/limit checks
// =========================================================================

#[tokio::test]
async fn consent_link_and_fetch_file_enforce_https_allow_list_redirects_and_limits()
-> anyhow::Result<()> {
    let stack = HostedStack::start().await?;
    let adapter = stack.adapter()?;

    // Consent link on a foreign host is refused.
    stack
        .fake
        .push_link_redirect_url("https://evil.example.test/link/hijack");
    let foreign_link = adapter.link("gmail", "opaque-1").await;
    assert!(matches!(
        foreign_link,
        Err(ProviderError::RefusedBeforeRun {
            kind: RejectKind::Permission,
            ..
        })
    ));

    // Consent link without `https` is refused.
    stack
        .fake
        .push_link_redirect_url(format!("http://{COMPOSIO_CONSENT_HOST}/link/insecure"));
    let http_link = adapter.link("gmail", "opaque-2").await;
    assert!(matches!(
        http_link,
        Err(ProviderError::RefusedBeforeRun {
            kind: RejectKind::Permission,
            ..
        })
    ));

    // Valid allow-listed `https` file download succeeds directly (never through relay, no x-api-key).
    let pdf_bytes = b"%PDF-1.4 ticket-42-valid".to_vec();
    stack.fake.register_file(
        "/projects/pr_1/ticket.pdf",
        FakeFile::Bytes {
            content_type: "application/pdf",
            bytes: pdf_bytes.clone(),
        },
    );
    stack.fake.clear_requests();
    stack.relay.clear_requests();
    let downloaded = adapter
        .fetch_file(
            &stack.fake.allowed_file_url("/projects/pr_1/ticket.pdf")?,
            1024,
        )
        .await?;
    assert_eq!(downloaded, pdf_bytes);
    assert!(
        stack.relay.requests().is_empty(),
        "fetch_file must download directly, never through the relay"
    );
    let file_req = stack
        .fake
        .requests()
        .into_iter()
        .find(|r| r.path == "/projects/pr_1/ticket.pdf")
        .ok_or_else(|| anyhow::anyhow!("missing file download request"))?;
    assert!(
        file_req.api_key.is_none(),
        "fetch_file must be a plain download without x-api-key"
    );

    // On-list `https` redirect succeeds.
    stack.fake.register_file(
        "/projects/pr_1/redir-ok",
        FakeFile::Redirect {
            status: StatusCode::FOUND,
            location: format!("https://{COMPOSIO_FILE_HOST}/projects/pr_1/ticket.pdf"),
        },
    );
    let redir_ok = adapter
        .fetch_file(
            &stack.fake.allowed_file_url("/projects/pr_1/redir-ok")?,
            1024,
        )
        .await?;
    assert_eq!(redir_ok, pdf_bytes);

    // Redirect OFF the allow-list is refused without touching the foreign target.
    stack.fake.register_file(
        "/projects/pr_1/redir-foreign",
        FakeFile::Redirect {
            status: StatusCode::FOUND,
            location: "https://evil.example.test/steal.pdf".to_string(),
        },
    );
    stack.fake.clear_requests();
    let redir_foreign = adapter
        .fetch_file(
            &stack
                .fake
                .allowed_file_url("/projects/pr_1/redir-foreign")?,
            1024,
        )
        .await;
    assert!(matches!(
        redir_foreign,
        Err(ProviderError::RefusedBeforeRun {
            kind: RejectKind::Permission,
            ..
        })
    ));
    assert_eq!(
        stack.fake.file_request_count(),
        1,
        "must not issue a second request after off-list redirect"
    );

    // Redirect downgrading to plain `http` is refused.
    stack.fake.register_file(
        "/projects/pr_1/redir-http",
        FakeFile::Redirect {
            status: StatusCode::TEMPORARY_REDIRECT,
            location: format!("http://{COMPOSIO_FILE_HOST}/projects/pr_1/ticket.pdf"),
        },
    );
    let redir_http = adapter
        .fetch_file(
            &stack.fake.allowed_file_url("/projects/pr_1/redir-http")?,
            1024,
        )
        .await;
    assert!(matches!(
        redir_http,
        Err(ProviderError::RefusedBeforeRun {
            kind: RejectKind::Permission,
            ..
        })
    ));

    // Initial foreign host and plain `http` are refused with ZERO requests.
    stack.fake.clear_requests();
    let foreign = adapter
        .fetch_file(&Url::parse("https://evil.example.test/file.pdf")?, 1024)
        .await;
    assert!(matches!(
        foreign,
        Err(ProviderError::RefusedBeforeRun {
            kind: RejectKind::Permission,
            ..
        })
    ));
    let plain_http = adapter
        .fetch_file(
            &Url::parse(&format!(
                "http://{COMPOSIO_FILE_HOST}/projects/pr_1/ticket.pdf"
            ))?,
            1024,
        )
        .await;
    assert!(matches!(
        plain_http,
        Err(ProviderError::RefusedBeforeRun {
            kind: RejectKind::Permission,
            ..
        })
    ));
    assert_eq!(stack.fake.file_request_count(), 0);

    // Body over limit (both with Content-Length and chunked without Content-Length).
    let over_cl = adapter
        .fetch_file(
            &stack.fake.allowed_file_url("/projects/pr_1/ticket.pdf")?,
            u64::try_from(pdf_bytes.len() - 1).unwrap_or(0),
        )
        .await;
    assert!(matches!(over_cl, Err(ProviderError::ReplyTooLarge { .. })));

    stack.fake.register_file(
        "/projects/pr_1/chunked.bin",
        FakeFile::Chunked {
            content_type: "application/octet-stream",
            chunks: vec![vec![b'a'; 10], vec![b'b'; 10], vec![b'c'; 10]],
        },
    );
    let over_chunked = adapter
        .fetch_file(
            &stack.fake.allowed_file_url("/projects/pr_1/chunked.bin")?,
            25,
        )
        .await;
    assert!(matches!(
        over_chunked,
        Err(ProviderError::ReplyTooLarge { .. })
    ));
    Ok(())
}

// =========================================================================
// 10. Signed bearer licence never leaks to Debug, error messages, or logs
// =========================================================================

#[tokio::test]
async fn canary_bearer_never_appears_in_debug_errors_or_logs() -> anyhow::Result<()> {
    let stack = HostedStack::start().await?;
    let canary_bearer = stack
        .billing
        .signed_licence()
        .await
        .ok_or_else(|| anyhow::anyhow!("missing signed licence"))?
        .bearer();

    let logs = LogBuffer::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(logs.clone())
        .with_ansi(false)
        .with_max_level(tracing::Level::TRACE)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let adapter = stack.adapter()?;
    assert!(!format!("{adapter:?}").contains(&canary_bearer));

    // Even if a misbehaving upstream echoes the bearer inside an error message, sanitize it out.
    stack.fake.script_route(
        "POST /tool_router/session",
        ScriptedReply::Json {
            status: StatusCode::BAD_REQUEST,
            body: json!({
                "error": {
                    "message": format!("bad request for bearer {canary_bearer}"),
                    "code": 400,
                    "slug": "BadRequest",
                    "status": 400
                }
            }),
        },
    );
    let err = adapter.prepare(&[]).await;
    let err_display = format!("{err:?}");
    assert!(
        !err_display.contains(&canary_bearer),
        "error message leaked canary bearer: {err_display}"
    );
    for part in canary_bearer.split('.').filter(|p| p.len() >= 12) {
        assert!(
            !err_display.contains(part),
            "error message leaked bearer segment: {err_display}"
        );
    }

    // Transport failure path also never logs or returns the bearer licence.
    stack.relay.shutdown().await;
    let transport_err = adapter.accounts().await;
    let transport_display = format!("{transport_err:?}");
    let log_text = logs.text();
    assert!(!transport_display.contains(&canary_bearer));
    assert!(!log_text.contains(&canary_bearer));
    for part in canary_bearer.split('.').filter(|p| p.len() >= 12) {
        assert!(!transport_display.contains(part));
        assert!(!log_text.contains(part));
    }
    Ok(())
}

// =========================================================================
// 11. Default hosted factory builds Composio when synthetic switch is off
// =========================================================================

#[test]
fn default_hosted_provider_factory_builds_composio_when_worker_url_is_set() -> anyhow::Result<()> {
    let worker_url = Url::parse("https://decisions.example.test")?;
    assert!(
        default_hosted_provider_factory(None).is_none(),
        "hosted factory must stay None when no decisions worker URL is configured"
    );
    let factory = default_hosted_provider_factory(Some(&worker_url))
        .ok_or_else(|| anyhow::anyhow!("expected hosted factory for decisions worker URL"))?;
    let built = factory(&Billing::for_test(true))
        .ok_or_else(|| anyhow::anyhow!("hosted factory must build Composio"))?;
    assert_eq!(built.name, COMPOSIO_PROVIDER_NAME);
    assert_eq!(built.consent_hosts, vec![COMPOSIO_CONSENT_HOST.to_string()]);
    Ok(())
}

// =========================================================================
// 12. End-to-end FILE_READS through Connectors + Composio + FakeRelay + FakeComposio
// =========================================================================

#[tokio::test]
async fn connectors_with_composio_saves_file_and_handles_redirects_and_25mb_cap()
-> anyhow::Result<()> {
    let stack = HostedStack::start().await?;
    stack.fake.state().tools.insert(
        "GMAIL_GET_ATTACHMENT".to_string(),
        fake_composio::FakeTool {
            slug: "GMAIL_GET_ATTACHMENT".to_string(),
            name: "Get attachment".to_string(),
            description: "Download a Gmail message attachment.".to_string(),
            toolkit_slug: "gmail".to_string(),
            input_parameters: json!({
                "type": "object",
                "required": ["message_id", "attachment_id", "file_name"],
                "properties": {
                    "user_id": { "type": "string" },
                    "message_id": { "type": "string" },
                    "attachment_id": { "type": "string" },
                    "file_name": { "type": "string" }
                }
            }),
            tags: vec!["readOnlyHint".to_string()],
            search_has_full_schema: true,
        },
    );

    let dir = tempfile::tempdir()?;
    let downloads_dir = dir.path().join("Downloads");
    let db = Database::open(dir.path().join("browserclaw.sqlite")).await?;
    let connectors = stack.connectors(
        db,
        Waits {
            account_list_ttl: Duration::ZERO,
            ..Waits::default()
        },
        vec![downloads_dir.clone()],
    )?;
    stack.fake.add_account(active_account(
        &stack.provider_user,
        "ca_gmail_files",
        "gmail",
        "files@example.test",
    ));
    connectors
        .seed_account_for_test(AccountRow {
            id: "acc_gmail_files".to_string(),
            connector: "gmail".to_string(),
            label: "personal".to_string(),
            address: Some("files@example.test".to_string()),
            address_confirmed: true,
            provider_account_id: "ca_gmail_files".to_string(),
            access: AccountAccess::Read,
            state: AccountRowState::Active,
            needs_sign_in: false,
            created_ms: 1_700_000_000_000,
        })
        .await?;

    let logs = LogBuffer::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(logs.clone())
        .with_ansi(false)
        .with_env_filter(tracing_subscriber::EnvFilter::new("claw_server=trace,info"))
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    // 1. Valid on-list redirect -> saves bytes, drops signed link, never sends x-api-key or hits relay.
    let pdf_bytes = b"%PDF-1.4\nComposio attachment\n%%EOF\n".to_vec();
    let canary_ok = "CANARY_COMPOSIO_OK_SIG_79";
    stack.fake.register_file(
        "/projects/pr_1/final.pdf",
        FakeFile::Bytes {
            content_type: "application/pdf",
            bytes: pdf_bytes.clone(),
        },
    );
    stack.fake.register_file(
        "/projects/pr_1/start-ok",
        FakeFile::Redirect {
            status: StatusCode::FOUND,
            location: format!(
                "https://{COMPOSIO_FILE_HOST}/projects/pr_1/final.pdf?sig={canary_ok}"
            ),
        },
    );
    stack.fake.script_execute(ScriptedReply::Json {
        status: StatusCode::OK,
        body: json!({
            "result_type": "completed",
            "data": {
                "file": {
                    "name": "boarding-pass.pdf",
                    "mimetype": "application/pdf",
                    "s3url": format!("https://{COMPOSIO_FILE_HOST}/projects/pr_1/start-ok?sig={canary_ok}")
                }
            },
            "error": null,
            "log_id": "log_file_ok"
        }),
    });

    let ok = connectors
        .call(
            Call {
                action: "GMAIL_GET_ATTACHMENT".to_string(),
                account: "personal".to_string(),
                input: json!({
                    "message_id": "m1",
                    "attachment_id": "a1",
                    "file_name": "boarding-pass.pdf"
                }),
                key: None,
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    let saved_path = match ok {
        Called::Done {
            data: Some(inert),
            note: None,
        } => {
            let val = inert.into_value();
            assert!(!val.to_string().contains(canary_ok));
            assert_eq!(val["file"]["name"], json!("boarding-pass.pdf"));
            assert_eq!(val["file"]["type"], json!("application/pdf"));
            assert_eq!(val["file"]["bytes"], json!(pdf_bytes.len()));
            val["file"]["path"]
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("missing path"))?
                .to_owned()
        }
        other => panic!("expected saved file reply, got {other:?}"),
    };
    assert_eq!(std::fs::read(&saved_path)?, pdf_bytes);
    let file_reqs: Vec<_> = stack
        .fake
        .requests()
        .into_iter()
        .filter(|r| r.path.starts_with("/projects/"))
        .collect();
    assert_eq!(file_reqs.len(), 2);
    assert!(file_reqs.iter().all(|r| r.api_key.is_none()));
    assert!(
        stack
            .relay
            .requests()
            .iter()
            .all(|r| !r.path.contains("/projects/")),
        "file downloads must not traverse the relay"
    );

    // 2. Off-list redirect -> Done { data: None, note: Some(_) }, no new file written.
    let canary_redir = "CANARY_COMPOSIO_OFFLIST_79";
    stack.fake.register_file(
        "/projects/pr_1/offlist",
        FakeFile::Redirect {
            status: StatusCode::FOUND,
            location: format!("https://evil.example.test/{canary_redir}"),
        },
    );
    stack.fake.script_execute(ScriptedReply::Json {
        status: StatusCode::OK,
        body: json!({
            "result_type": "completed",
            "data": {
                "file": {
                    "name": "bad-redir.pdf",
                    "mimetype": "application/pdf",
                    "s3url": format!("https://{COMPOSIO_FILE_HOST}/projects/pr_1/offlist?sig={canary_redir}")
                }
            },
            "error": null,
            "log_id": "log_file_offlist"
        }),
    });
    let offlist = connectors
        .call(
            Call {
                action: "GMAIL_GET_ATTACHMENT".to_string(),
                account: "personal".to_string(),
                input: json!({
                    "message_id": "m2",
                    "attachment_id": "a2",
                    "file_name": "bad-redir.pdf"
                }),
                key: None,
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    match offlist {
        Called::Done {
            data: None,
            note: Some(note),
        } => {
            assert!(!note.contains(canary_redir));
            assert!(!note.contains("evil.example.test"));
        }
        other => panic!("expected Done with note for off-list redirect, got {other:?}"),
    }

    // 3. Chunked stream exceeding 25 MB -> Done { data: None, note: Some(_) }, no new file written.
    let canary_huge = "CANARY_COMPOSIO_HUGE_79";
    let mut chunks: Vec<Vec<u8>> = (0..25).map(|_| vec![b'x'; 1024 * 1024]).collect();
    chunks.push(vec![b'!']);
    stack.fake.register_file(
        "/projects/pr_1/over-25mb",
        FakeFile::Chunked {
            content_type: "application/octet-stream",
            chunks,
        },
    );
    stack.fake.script_execute(ScriptedReply::Json {
        status: StatusCode::OK,
        body: json!({
            "result_type": "completed",
            "data": {
                "file": {
                    "name": "too-big.bin",
                    "mimetype": "application/octet-stream",
                    "s3url": format!("https://{COMPOSIO_FILE_HOST}/projects/pr_1/over-25mb?sig={canary_huge}")
                }
            },
            "error": null,
            "log_id": "log_file_huge"
        }),
    });
    let huge = connectors
        .call(
            Call {
                action: "GMAIL_GET_ATTACHMENT".to_string(),
                account: "personal".to_string(),
                input: json!({
                    "message_id": "m3",
                    "attachment_id": "a3",
                    "file_name": "too-big.bin"
                }),
                key: None,
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    match huge {
        Called::Done {
            data: None,
            note: Some(note),
        } => {
            assert!(!note.contains(canary_huge));
            assert!(
                note.contains("25 MB"),
                "note should explain 25 MB limit: {note}"
            );
        }
        other => panic!("expected Done with note for >25 MB stream, got {other:?}"),
    }

    // Only the single valid file exists in downloads_dir.
    let entries: Vec<_> = std::fs::read_dir(&downloads_dir)?.collect::<Result<Vec<_>, _>>()?;
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].path(), std::path::PathBuf::from(&saved_path));

    // Zero canary URLs leaked into claw_server tracing logs.
    let log_text = logs.text();
    for canary in [canary_ok, canary_redir, canary_huge] {
        assert!(
            !log_text.contains(canary),
            "canary `{canary}` leaked into claw_server logs: {log_text}"
        );
    }
    Ok(())
}

// =========================================================================
// 16. Cross-user isolation on `Composio::delete` and `Connectors::disconnect`
// =========================================================================

#[tokio::test]
async fn composio_delete_and_connectors_disconnect_never_delete_another_users_account()
-> anyhow::Result<()> {
    let stack = HostedStack::start().await?;

    // Activate a second install against the same gateway to represent another user behind the relay.
    let other_dir = tempfile::tempdir()?;
    let other_billing = Billing::open(
        Some(stack.gateway.config()?),
        other_dir.path().to_path_buf(),
        CancellationToken::new(),
    )
    .await;
    other_billing
        .activate(Secret::new(LICENCE_KEY.to_string()), None)
        .await
        .map_err(|err| anyhow::anyhow!("second install activate failed: {err:?}"))?;
    let other_bearer = other_billing
        .signed_licence()
        .await
        .ok_or_else(|| anyhow::anyhow!("missing second signed licence"))?
        .bearer();
    let other_install_id = FakeRelay::install_id_from_bearer(&other_bearer)
        .ok_or_else(|| anyhow::anyhow!("missing second installId"))?;
    let other_user = FakeRelay::provider_user_for_install(&other_install_id);
    assert_ne!(other_user, stack.provider_user);

    let other_account = ProviderAccountId::new("ca_other_users_gmail");
    stack.fake.add_account(active_account(
        &other_user,
        other_account.as_str(),
        "gmail",
        "other@example.test",
    ));

    // Direct adapter call: Composio verifies ownership before sending DELETE /connected_accounts/{id}.
    let adapter = stack.adapter()?;
    let direct_err = adapter.delete(&other_account).await;
    assert!(
        matches!(
            direct_err,
            Err(ProviderError::RefusedBeforeRun {
                kind: RejectKind::NotFound,
                ..
            })
        ),
        "expected NotFound for foreign user's account, got {direct_err:?}"
    );
    assert!(
        !stack
            .fake
            .requests()
            .iter()
            .any(|r| r.method == "DELETE" && r.path.contains(other_account.as_str())),
        "Composio::delete must never issue HTTP DELETE for another user's account"
    );

    // Module + Composio integration: even if User B's provider account id is planted into a
    // local SQLite row, `Connectors::disconnect` sends zero DELETE requests to Composio and
    // leaves User B's account intact.
    let temp = tempfile::tempdir()?;
    let db = Database::open(temp.path().join("connectors-isolation.sqlite")).await?;
    let connectors = stack.connectors(
        db,
        Waits {
            account_list_ttl: Duration::ZERO,
            ..Waits::default()
        },
        vec![temp.path().join("Downloads")],
    )?;

    let planted_id = claw_server::services::connectors::AccountId::generate();
    connectors
        .seed_account_for_test(AccountRow {
            id: planted_id.as_str().to_string(),
            connector: "gmail".to_string(),
            label: "work".to_string(),
            address: Some("other@example.test".to_string()),
            address_confirmed: true,
            provider_account_id: other_account.as_str().to_string(),
            access: AccountAccess::ReadAndChange,
            state: AccountRowState::Active,
            needs_sign_in: false,
            created_ms: 1_764_772_200_000,
        })
        .await?;

    stack.fake.clear_requests();
    let _ = connectors.disconnect(&planted_id).await?;
    assert!(
        !stack
            .fake
            .requests()
            .iter()
            .any(|r| r.method == "DELETE" && r.path.contains(other_account.as_str())),
        "disconnect on a planted foreign row must never issue HTTP DELETE to Composio"
    );

    // Verify User B's account is still active and untouched at the provider.
    let other_adapter = Composio::new_hosted(stack.config()?, other_billing)?;
    let other_accounts = other_adapter.accounts().await?;
    assert!(
        other_accounts.iter().any(|acc| acc.id == other_account),
        "second user's account must remain intact at Composio"
    );
    Ok(())
}
