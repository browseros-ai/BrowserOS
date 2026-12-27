//! Real-host acceptance tests for ticket 06 (`neo.searchConnectors`, `neo.callConnector`,
//! `neo.connectAccount`) running through the embedded QuickJS SDK, `RunHost`, `Connectors`,
//! real SQLite, real `EngineTabs`, real HTTP sessions route, and the in-memory `Synthetic` provider.

#[allow(dead_code)]
#[path = "support/desktop.rs"]
mod desktop;

use std::{
    collections::BTreeSet,
    io,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};

use browseros_core::TabId;
use claw_server::{
    db::connectors::{AccountRow, AccountRowState, WriteRowState},
    services::{
        billing::Billing,
        connectors::{
            Access, AccountId, Confirm, MAX_FILE_BYTES, ProviderAccount, ProviderAccountId,
            ProviderAccountStatus, ProviderError, RULES as CONNECTOR_RULES, RejectKind, RequestId,
            SetupStatus, Waits as ConnectorWaits,
            provider::synthetic::{
                DEFAULT_FILE_HOST, DEFAULT_HOSTED_USER, DEFAULT_PROJECT, RecordedRequest,
                Synthetic, SyntheticLinkOutcome, SyntheticOutcome,
            },
        },
        flow::{self, FlowStatus, store},
        skills::{CreateSkill, SkillOrigin},
    },
};
use desktop::{DesktopHarness, DesktopOptions, UploadFixture, World, normal_window, profile, tab};
use neo_trace::Delivery;
use serde_json::{Value, json};
use tokio::sync::Notify;
use tracing_subscriber::fmt::MakeWriter;

const COCKPIT_CONNECTORS_URL: &str =
    "chrome-extension://pjimfkbpehlcllblajnpfamdfjhhlgkc/newtab.html#/connectors";
const COCKPIT_TAB: i64 = 102;

const ALLOWED_AUDIT_KEYS: &[&str] = &[
    "method",
    "connector",
    "connectorName",
    "action",
    "actionTitle",
    "label",
    "class",
    "status",
    "reason",
    "durationMs",
];

fn default_world() -> World {
    World::new(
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
    )
}

async fn start_connector_harness(
    ultrafast: bool,
    waits: ConnectorWaits,
) -> anyhow::Result<(DesktopHarness, Synthetic, Billing, String)> {
    let synthetic = Synthetic::with_default_fixture();
    let billing = Billing::for_test(false);
    let harness = DesktopHarness::start_configured(
        default_world(),
        ultrafast,
        DesktopOptions {
            billing: Some(billing.clone()),
            connectors: Some((synthetic.hosted_factory(), waits, CONNECTOR_RULES)),
            ..Default::default()
        },
    )
    .await?;
    let session = harness.connect("Claude Code").await?;
    Ok((harness, synthetic, billing, session))
}

async fn enable_hosted_connectors(harness: &DesktopHarness, billing: &Billing) {
    billing.set_ultrafast_for_test(true).await;
    harness.state.connectors.sync_with_plan().await;
}

async fn seed_account(
    harness: &DesktopHarness,
    synthetic: &Synthetic,
    connector: &str,
    label: &str,
    address: &str,
    access: Access,
) -> anyhow::Result<(AccountId, ProviderAccountId)> {
    let local_id = AccountId::generate();
    let provider_id = ProviderAccountId::generate();
    synthetic.add_account(
        DEFAULT_PROJECT,
        DEFAULT_HOSTED_USER,
        ProviderAccount {
            id: provider_id.clone(),
            connector: connector.to_owned(),
            status: ProviderAccountStatus::Active,
            disabled: false,
            display: Some(address.to_owned()),
        },
        Some(address.to_owned()),
    );
    harness
        .state
        .connectors
        .seed_account_for_test(AccountRow {
            id: local_id.as_str().to_owned(),
            connector: connector.to_owned(),
            label: label.to_owned(),
            address: Some(address.to_owned()),
            address_confirmed: true,
            provider_account_id: provider_id.as_str().to_owned(),
            access: access.into(),
            state: AccountRowState::Active,
            needs_sign_in: false,
            created_ms: 1_700_000_000_000,
        })
        .await?;
    Ok((local_id, provider_id))
}

fn returned_value(result: &Value) -> Value {
    if let Some(value) = result["structuredContent"].get("value") {
        return value.clone();
    }
    let raw = result["content"][0]["text"].as_str().unwrap_or_default();
    serde_json::from_str(raw)
        .or_else(|_| serde_json::from_str(raw.lines().next().unwrap_or_default()))
        .unwrap_or_else(|_| Value::String(raw.to_owned()))
}

fn run_meta(result: &Value) -> &Value {
    &result["_meta"]["com.browseros.neo/run"]
}

fn run_effects(result: &Value) -> &str {
    run_meta(result)["effects"].as_str().unwrap_or_default()
}

fn run_id(result: &Value) -> anyhow::Result<String> {
    run_meta(result)["id"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| anyhow::anyhow!("missing sdk run id in {result}"))
}

fn contains_key_recursive(value: &Value, needle: &str) -> bool {
    match value {
        Value::Object(map) => {
            map.contains_key(needle)
                || map
                    .values()
                    .any(|child| contains_key_recursive(child, needle))
        }
        Value::Array(items) => items
            .iter()
            .any(|item| contains_key_recursive(item, needle)),
        _ => false,
    }
}

fn api_url(harness: &DesktopHarness, path: &str) -> anyhow::Result<String> {
    let base = harness
        .base_url
        .strip_suffix("/mcp")
        .ok_or_else(|| anyhow::anyhow!("unexpected base_url {}", harness.base_url))?;
    Ok(format!("{base}{path}"))
}

async fn fetch_session_detail(harness: &DesktopHarness, session_id: &str) -> anyhow::Result<Value> {
    harness.state.audit_worker.flush_session(session_id).await?;
    let response = harness
        .http
        .get(api_url(harness, &format!("/api/v1/sessions/{session_id}"))?)
        .send()
        .await?;
    anyhow::ensure!(
        response.status().is_success(),
        "GET /api/v1/sessions/{session_id} failed: {}",
        response.status()
    );
    Ok(response.json().await?)
}

fn connector_child_metas(session_detail: &Value) -> anyhow::Result<Vec<Value>> {
    let dispatches = session_detail["dispatches"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("dispatches missing: {session_detail}"))?;
    let mut metas = Vec::new();
    for row in dispatches {
        if row["toolName"] == "connectors" {
            let raw = row["resultMeta"]
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("connector row missing resultMeta: {row}"))?;
            metas.push(serde_json::from_str::<Value>(raw)?);
        }
    }
    Ok(metas)
}

#[derive(Clone, Default)]
struct LogBuffer(Arc<Mutex<Vec<u8>>>);

impl LogBuffer {
    fn text(&self) -> String {
        let bytes = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

struct LogWriter(Arc<Mutex<Vec<u8>>>);

impl io::Write for LogWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for LogBuffer {
    type Writer = LogWriter;

    fn make_writer(&'a self) -> Self::Writer {
        LogWriter(self.0.clone())
    }
}

/// Global log capture across every Tokio worker thread (including server tasks and `AuditWorker`).
/// Captures `claw_server` and `neo_server` at `DEBUG`+ and all external crates at `INFO`+
/// (matching production `CLAW_LOG=info` without `rmcp::service`'s `DEBUG` raw wire response dumps).
fn captured_server_logs() -> &'static LogBuffer {
    static LOGS: OnceLock<LogBuffer> = OnceLock::new();
    LOGS.get_or_init(|| {
        let logs = LogBuffer::default();
        let subscriber = tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::new(
                "claw_server=debug,neo_server=debug,info",
            ))
            .with_ansi(false)
            .with_writer(logs.clone())
            .finish();
        let _ = tracing::subscriber::set_global_default(subscriber);
        logs
    })
}

// =========================================================================
// 1. Gate off refuses cleanly; searchConnectors & connectAccount answer `address`, never `identity`
// =========================================================================

#[tokio::test]
async fn search_and_connect_answer_address_never_identity_and_gate_off_refuses()
-> anyhow::Result<()> {
    let (harness, synthetic, billing, session) =
        start_connector_harness(false, ConnectorWaits::default()).await?;

    // Before Ultrafast entitlement is active, every connector method throws UNSUPPORTED with delivery not_sent.
    let gated = harness
        .run(
            &session,
            r#"
            const results = [];
            for (const call of [
              () => neo.searchConnectors({}),
              () => neo.callConnector({ action: 'GMAIL_FETCH_EMAILS', account: 'personal', input: {} }),
              () => neo.connectAccount({ connector: 'gmail', label: 'personal' }),
            ]) {
              try {
                await call();
                results.push({ ok: true });
              } catch (e) {
                results.push({ ok: false, code: e.code, delivery: e.delivery });
              }
            }
            return results;
            "#,
        )
        .await?;
    assert_eq!(run_effects(&gated), "none", "{gated}");
    assert_eq!(
        DesktopHarness::run_json(&gated),
        json!([
            { "ok": false, "code": "unsupported", "delivery": "not_sent" },
            { "ok": false, "code": "unsupported", "delivery": "not_sent" },
            { "ok": false, "code": "unsupported", "delivery": "not_sent" },
        ])
    );

    enable_hosted_connectors(&harness, &billing).await;
    seed_account(
        &harness,
        &synthetic,
        "gmail",
        "personal",
        "personal@example.test",
        Access::Read,
    )
    .await?;

    let searched = harness
        .run(
            &session,
            r#"return await neo.searchConnectors({ query: 'email', connector: 'gmail', limit: 5 });"#,
        )
        .await?;
    assert_ne!(searched["isError"], json!(true), "{searched}");
    let searched_val = DesktopHarness::run_json(&searched);
    assert!(
        !contains_key_recursive(&searched_val, "identity"),
        "searchConnectors must never return `identity`: {searched_val}"
    );
    assert_eq!(searched_val["accounts"][0]["label"], "personal");
    assert_eq!(
        searched_val["accounts"][0]["address"],
        "personal@example.test"
    );
    assert_eq!(searched_val["accounts"][0]["status"], "connected");
    assert_eq!(searched_val["accounts"][0]["access"], "read");
    assert!(
        searched_val["actions"]
            .as_array()
            .is_some_and(|a| !a.is_empty()),
        "expected gmail actions in {searched_val}"
    );

    // Repeat connectAccount for an already-connected label returns `connected` carrying `address`, never `identity`.
    let connected = harness
        .run(
            &session,
            r#"return await neo.connectAccount({ connector: 'gmail', label: 'personal' });"#,
        )
        .await?;
    let connected_val = DesktopHarness::run_json(&connected);
    assert!(
        !contains_key_recursive(&connected_val, "identity"),
        "connectAccount must never return `identity`: {connected_val}"
    );
    assert_eq!(
        connected_val,
        json!({
            "status": "connected",
            "account": {
                "label": "personal",
                "address": "personal@example.test",
                "access": "read",
            }
        })
    );

    harness.shutdown().await;
    Ok(())
}

// =========================================================================
// 2. Effect tracking on operation records: reviewed read = none, unreviewed read & change = once
// =========================================================================

#[tokio::test]
async fn reviewed_read_reports_no_effect_while_unreviewed_read_and_change_mark_sent_once()
-> anyhow::Result<()> {
    let (harness, synthetic, billing, session) =
        start_connector_harness(false, ConnectorWaits::default()).await?;
    enable_hosted_connectors(&harness, &billing).await;
    seed_account(
        &harness,
        &synthetic,
        "gmail",
        "personal",
        "personal@example.test",
        Access::Read,
    )
    .await?;
    seed_account(
        &harness,
        &synthetic,
        "slack",
        "work",
        "work@example.test",
        Access::ReadAndChange,
    )
    .await?;
    seed_account(
        &harness,
        &synthetic,
        "googlecalendar",
        "work",
        "work@example.test",
        Access::ReadAndChange,
    )
    .await?;

    // Run A: two reviewed reads only -> run effects MUST be "none", every op delivery = NotSent.
    let reads_only = harness
        .run(
            &session,
            r#"
            const a = await neo.callConnector({ action: 'GMAIL_FETCH_EMAILS', account: 'personal', input: { query: 'ticket' } });
            const b = await neo.callConnector({ action: 'GMAIL_GET_PROFILE', account: 'personal', input: {} });
            return { a: a.status, b: b.status };
            "#,
        )
        .await?;
    assert_eq!(
        DesktopHarness::run_json(&reads_only),
        json!({ "a": "done", "b": "done" })
    );
    assert_eq!(run_effects(&reads_only), "none", "{reads_only}");
    let read_ops = harness
        .state
        .neo
        .trace_operations_for_test(&run_id(&reads_only)?)
        .await;
    let call_ops: Vec<_> = read_ops
        .iter()
        .filter(|op| op.name == "neo.callConnector")
        .collect();
    assert_eq!(call_ops.len(), 2);
    assert!(
        call_ops
            .iter()
            .all(|op| op.delivery == Some(Delivery::NotSent)),
        "reviewed reads must never mark sent: {call_ops:?}"
    );

    // Run B: one reviewed read + one unreviewed read -> effects "done", exactly 1 op marked Done.
    let unreviewed = harness
        .run(
            &session,
            r#"
            const r = await neo.callConnector({ action: 'GMAIL_FETCH_EMAILS', account: 'personal', input: {} });
            const u = await neo.callConnector({ action: 'SLACK_LIST_MESSAGES', account: 'work', input: { channel: 'C1' } });
            return { r: r.status, u: u.status };
            "#,
        )
        .await?;
    assert_eq!(
        DesktopHarness::run_json(&unreviewed),
        json!({ "r": "done", "u": "done" })
    );
    assert_eq!(run_effects(&unreviewed), "done", "{unreviewed}");
    let unreviewed_ops = harness
        .state
        .neo
        .trace_operations_for_test(&run_id(&unreviewed)?)
        .await;
    let done_count = unreviewed_ops
        .iter()
        .filter(|op| op.name == "neo.callConnector" && op.delivery == Some(Delivery::Done))
        .count();
    let not_sent_count = unreviewed_ops
        .iter()
        .filter(|op| op.name == "neo.callConnector" && op.delivery == Some(Delivery::NotSent))
        .count();
    assert_eq!(
        done_count, 1,
        "unreviewed read must mark sent exactly once: {unreviewed_ops:?}"
    );
    assert_eq!(
        not_sent_count, 1,
        "reviewed read must stay not_sent: {unreviewed_ops:?}"
    );

    // Run C: one reviewed read + one change -> effects "done", exactly 1 op marked Done.
    let change = harness
        .run(
            &session,
            r#"
            const r = await neo.callConnector({ action: 'GMAIL_FETCH_EMAILS', account: 'personal', input: {} });
            const c = await neo.callConnector({
              action: 'GOOGLECALENDAR_CREATE_EVENT',
              account: 'work',
              key: 'movie:TEST-42',
              input: { summary: 'Movie', start_datetime: '2026-12-27T19:00:00', timezone: 'America/Los_Angeles', create_meeting_room: false, send_updates: 'none' }
            });
            return { r: r.status, c: c.status };
            "#,
        )
        .await?;
    assert_eq!(
        DesktopHarness::run_json(&change),
        json!({ "r": "done", "c": "done" })
    );
    assert_eq!(run_effects(&change), "done", "{change}");
    let change_ops = harness
        .state
        .neo
        .trace_operations_for_test(&run_id(&change)?)
        .await;
    let change_done = change_ops
        .iter()
        .filter(|op| op.name == "neo.callConnector" && op.delivery == Some(Delivery::Done))
        .count();
    let change_not_sent = change_ops
        .iter()
        .filter(|op| op.name == "neo.callConnector" && op.delivery == Some(Delivery::NotSent))
        .count();
    assert_eq!(
        change_done, 1,
        "change must mark sent exactly once: {change_ops:?}"
    );
    assert_eq!(change_not_sent, 1);

    // Repeat of the same change answers `already_done` with effects "none" and zero Run requests.
    synthetic.clear_requests();
    let repeat = harness
        .run(
            &session,
            r#"
            return await neo.callConnector({
              action: 'GOOGLECALENDAR_CREATE_EVENT',
              account: 'work',
              key: 'movie:TEST-42',
              input: { summary: 'Movie', start_datetime: '2026-12-27T19:00:00', timezone: 'America/Los_Angeles', create_meeting_room: false, send_updates: 'none' }
            });
            "#,
        )
        .await?;
    let repeat_val = DesktopHarness::run_json(&repeat);
    assert_eq!(repeat_val["status"], "already_done", "{repeat_val}");
    assert!(repeat_val["at"].is_string(), "{repeat_val}");
    assert_eq!(run_effects(&repeat), "none", "{repeat}");
    assert!(
        !synthetic
            .requests()
            .iter()
            .any(|r| matches!(r, RecordedRequest::Run { .. })),
        "already_done must not send a provider run request"
    );

    harness.shutdown().await;
    Ok(())
}

// =========================================================================
// 3. Every row of Design 7.8 gives the stated answer and run delivery
// =========================================================================

#[tokio::test]
async fn every_row_of_design_7_8_gives_stated_answer_and_run_delivery() -> anyhow::Result<()> {
    let waits = ConnectorWaits {
        account_list_ttl: Duration::ZERO,
        ..ConnectorWaits::default()
    };
    let (harness, synthetic, billing, session) = start_connector_harness(false, waits).await?;
    enable_hosted_connectors(&harness, &billing).await;
    seed_account(
        &harness,
        &synthetic,
        "gmail",
        "personal",
        "personal@example.test",
        Access::Read,
    )
    .await?;
    seed_account(
        &harness,
        &synthetic,
        "slack",
        "work",
        "work@example.test",
        Access::ReadAndChange,
    )
    .await?;
    seed_account(
        &harness,
        &synthetic,
        "googlecalendar",
        "work",
        "work@example.test",
        Access::ReadAndChange,
    )
    .await?;

    let call_catch = |action: &str, account: &str, input: Value, key: Option<&str>| {
        let mut args = json!({ "action": action, "account": account, "input": input });
        if let Some(k) = key {
            args["key"] = json!(k);
        }
        format!(
            "try {{ return {{ ok: true, value: await neo.callConnector({args}) }}; }} \
             catch (e) {{ return {{ ok: false, code: e.code, delivery: e.delivery, retryable: e.retryable, message: e.message }}; }}"
        )
    };

    let cal_input = |tag: &str| {
        json!({
            "summary": format!("Event {tag}"),
            "start_datetime": "2026-12-27T19:00:00"
        })
    };

    // Row 1: Local refusal (invalid input schema) -> INVALID_INPUT, not_sent, effects none.
    let row1 = harness
        .run(
            &session,
            &call_catch(
                "GOOGLECALENDAR_CREATE_EVENT",
                "work",
                json!({ "summary": 42 }),
                Some("row1"),
            ),
        )
        .await?;
    let row1_val = DesktopHarness::run_json(&row1);
    assert_eq!(row1_val["code"], "invalid_input", "{row1_val}");
    assert_eq!(row1_val["delivery"], "not_sent", "{row1_val}");
    assert_eq!(run_effects(&row1), "none");

    // Row 2: Failure to prepare (before send mark) -> HOST_ERROR, not_sent, retryable, no row.
    for (action, account, input, key) in [
        ("GMAIL_FETCH_EMAILS", "personal", json!({}), None),
        (
            "SLACK_LIST_MESSAGES",
            "work",
            json!({ "channel": "C1" }),
            None,
        ),
        (
            "GOOGLECALENDAR_CREATE_EVENT",
            "work",
            cal_input("row2"),
            Some("row2"),
        ),
    ] {
        synthetic.push_prepare_outcome(Err(ProviderError::NotSent("session down".to_owned())));
        let res = harness
            .run(&session, &call_catch(action, account, input, key))
            .await?;
        let val = DesktopHarness::run_json(&res);
        assert_eq!(val["code"], "host_error", "{action}: {val}");
        assert_eq!(val["delivery"], "not_sent", "{action}: {val}");
        assert_eq!(val["retryable"], true, "{action}: {val}");
        assert_eq!(run_effects(&res), "none", "{action}: {res}");
    }
    assert!(
        harness
            .state
            .connectors
            .list_writes_for_test()
            .await?
            .is_empty(),
        "prepare failure must leave no ledger row"
    );

    // Row 3: Request never left after the mark -> reviewed read: retryable not_sent;
    // unreviewed read & change: definite HOST_ERROR with delivery done, row released.
    synthetic.push_action_outcome(
        "GMAIL_FETCH_EMAILS",
        SyntheticOutcome::NotSent("dns failed".to_owned()),
    );
    let r3_read = harness
        .run(
            &session,
            &call_catch("GMAIL_FETCH_EMAILS", "personal", json!({}), None),
        )
        .await?;
    let r3_read_val = DesktopHarness::run_json(&r3_read);
    assert_eq!(r3_read_val["code"], "host_error");
    assert_eq!(r3_read_val["delivery"], "not_sent");
    assert_eq!(r3_read_val["retryable"], true);
    assert_eq!(run_effects(&r3_read), "none");

    synthetic.push_action_outcome(
        "SLACK_LIST_MESSAGES",
        SyntheticOutcome::NotSent("socket reset".to_owned()),
    );
    let r3_unrev = harness
        .run(
            &session,
            &call_catch(
                "SLACK_LIST_MESSAGES",
                "work",
                json!({ "channel": "C1" }),
                None,
            ),
        )
        .await?;
    let r3_unrev_val = DesktopHarness::run_json(&r3_unrev);
    assert_eq!(r3_unrev_val["code"], "host_error");
    assert_eq!(r3_unrev_val["delivery"], "done");
    assert_eq!(r3_unrev_val["retryable"], false);
    assert_eq!(run_effects(&r3_unrev), "done");

    synthetic.push_action_outcome(
        "GOOGLECALENDAR_CREATE_EVENT",
        SyntheticOutcome::NotSent("connection refused".to_owned()),
    );
    let r3_chg = harness
        .run(
            &session,
            &call_catch(
                "GOOGLECALENDAR_CREATE_EVENT",
                "work",
                cal_input("row3"),
                Some("row3"),
            ),
        )
        .await?;
    let r3_chg_val = DesktopHarness::run_json(&r3_chg);
    assert_eq!(r3_chg_val["code"], "host_error");
    assert_eq!(r3_chg_val["delivery"], "done");
    assert_eq!(r3_chg_val["retryable"], false);
    assert_eq!(run_effects(&r3_chg), "done");
    assert!(
        harness
            .state
            .connectors
            .list_writes_for_test()
            .await?
            .is_empty(),
        "NotSent after mark must release the change ledger row so calling again is safe"
    );

    // Row 4: Provider refused before running (429 rate_limit) -> kind + bounded message,
    // reviewed read not_sent/retryable; unreviewed & change definite delivery done, row released.
    for (action, account, input, key, expected_delivery, expected_effects) in [
        (
            "GMAIL_FETCH_EMAILS",
            "personal",
            json!({}),
            None,
            "not_sent",
            "none",
        ),
        (
            "SLACK_LIST_MESSAGES",
            "work",
            json!({ "channel": "C1" }),
            None,
            "done",
            "done",
        ),
        (
            "GOOGLECALENDAR_CREATE_EVENT",
            "work",
            cal_input("row4"),
            Some("row4"),
            "done",
            "done",
        ),
    ] {
        synthetic.push_action_outcome(
            action,
            SyntheticOutcome::RefuseBeforeRun {
                kind: RejectKind::RateLimit,
                message: "too many requests".to_owned(),
            },
        );
        let res = harness
            .run(&session, &call_catch(action, account, input, key))
            .await?;
        let val = DesktopHarness::run_json(&res);
        assert_eq!(val["code"], "host_error", "{action}: {val}");
        assert_eq!(val["delivery"], expected_delivery, "{action}: {val}");
        assert!(
            val["message"]
                .as_str()
                .is_some_and(|m| m.contains("rate_limit") && m.contains("too many requests")),
            "{action}: {val}"
        );
        assert_eq!(run_effects(&res), expected_effects, "{action}: {res}");
    }
    assert!(
        harness
            .state
            .connectors
            .list_writes_for_test()
            .await?
            .is_empty(),
        "RefuseBeforeRun must release the change row"
    );

    // Row 5: Account state refused (422) / 401 with working key -> needs_account: expired;
    // reviewed read effects none; unreviewed & change effects done and row released.
    let (r5_gmail_id, _) = seed_account(
        &harness,
        &synthetic,
        "gmail",
        "r5read",
        "r5read@example.test",
        Access::Read,
    )
    .await?;
    synthetic.push_action_outcome(
        "GMAIL_FETCH_EMAILS",
        SyntheticOutcome::RefuseBeforeRun {
            kind: RejectKind::AccountState,
            message: "token revoked".to_owned(),
        },
    );
    let r5_read = harness
        .run(
            &session,
            &call_catch("GMAIL_FETCH_EMAILS", "r5read", json!({}), None),
        )
        .await?;
    let r5_read_val = DesktopHarness::run_json(&r5_read);
    assert_eq!(r5_read_val["ok"], true);
    assert_eq!(r5_read_val["value"]["status"], "needs_account");
    assert_eq!(r5_read_val["value"]["reason"], "expired");
    assert_eq!(run_effects(&r5_read), "none");
    let _ = r5_gmail_id;

    let (_r5_slack_id, _) = seed_account(
        &harness,
        &synthetic,
        "slack",
        "r5unrev",
        "r5unrev@example.test",
        Access::ReadAndChange,
    )
    .await?;
    synthetic.push_action_outcome(
        "SLACK_LIST_MESSAGES",
        SyntheticOutcome::RefuseBeforeRun {
            kind: RejectKind::AccountState,
            message: "slack token expired".to_owned(),
        },
    );
    let r5_unrev = harness
        .run(
            &session,
            &call_catch(
                "SLACK_LIST_MESSAGES",
                "r5unrev",
                json!({ "channel": "C1" }),
                None,
            ),
        )
        .await?;
    let r5_unrev_val = returned_value(&r5_unrev);
    assert_eq!(r5_unrev_val["ok"], true);
    assert_eq!(r5_unrev_val["value"]["status"], "needs_account");
    assert_eq!(r5_unrev_val["value"]["reason"], "expired");
    assert_eq!(run_effects(&r5_unrev), "done");

    let (_r5_cal_id, _) = seed_account(
        &harness,
        &synthetic,
        "googlecalendar",
        "r5chg",
        "r5chg@example.test",
        Access::ReadAndChange,
    )
    .await?;
    synthetic.push_action_outcome(
        "GOOGLECALENDAR_CREATE_EVENT",
        SyntheticOutcome::Unauthorized,
    );
    let r5_chg = harness
        .run(
            &session,
            &call_catch(
                "GOOGLECALENDAR_CREATE_EVENT",
                "r5chg",
                cal_input("row5"),
                Some("row5"),
            ),
        )
        .await?;
    let r5_chg_val = DesktopHarness::run_json(&r5_chg);
    assert_eq!(r5_chg_val["ok"], true);
    assert_eq!(r5_chg_val["value"]["status"], "needs_account");
    assert_eq!(r5_chg_val["value"]["reason"], "expired");
    assert_eq!(run_effects(&r5_chg), "done");
    assert_eq!(
        harness.state.connectors.setup_status().await,
        SetupStatus::Ready
    );
    assert!(
        harness
            .state
            .connectors
            .list_writes_for_test()
            .await?
            .is_empty(),
        "401 account refusal must release the change row"
    );

    // Row 6: 401 on run AND 401 on project account list -> ProviderRefused(Permission)
    // (`host_error`), write row released, setup stays Ready (no KeyRejected state in proxy-only mode).
    synthetic.push_action_outcome(
        "GOOGLECALENDAR_CREATE_EVENT",
        SyntheticOutcome::Unauthorized,
    );
    // Queue Unauthorized for the second accounts() call (the 401 check after the initial list).
    synthetic.push_accounts_outcome(Ok(()));
    synthetic.push_accounts_outcome(Err(ProviderError::Unauthorized));
    let r6 = harness
        .run(
            &session,
            &call_catch(
                "GOOGLECALENDAR_CREATE_EVENT",
                "work",
                cal_input("row6"),
                Some("row6"),
            ),
        )
        .await?;
    let r6_val = DesktopHarness::run_json(&r6);
    assert_eq!(r6_val["code"], "host_error", "{r6_val}");
    assert_eq!(r6_val["delivery"], "done", "{r6_val}");
    assert_eq!(r6_val["retryable"], false, "{r6_val}");
    assert_eq!(
        harness.state.connectors.setup_status().await,
        SetupStatus::Ready
    );
    assert!(
        harness
            .state
            .connectors
            .list_writes_for_test()
            .await?
            .is_empty(),
        "401 refusal must release the change row"
    );

    // Row 7: HTTP 200 failure / dropped reply -> reviewed read: HOST_ERROR retryable not_sent;
    // unreviewed read & change: HOST_ERROR ambiguous, delivery unknown, effects unknown, row unknown.
    synthetic.push_action_outcome(
        "GMAIL_FETCH_EMAILS",
        SyntheticOutcome::Http200Failure("upstream error".to_owned()),
    );
    let r7_read = harness
        .run(
            &session,
            &call_catch("GMAIL_FETCH_EMAILS", "personal", json!({}), None),
        )
        .await?;
    let r7_read_val = DesktopHarness::run_json(&r7_read);
    assert_eq!(r7_read_val["code"], "host_error");
    assert_eq!(r7_read_val["delivery"], "not_sent");
    assert_eq!(r7_read_val["retryable"], true);
    assert_eq!(run_effects(&r7_read), "none");

    synthetic.push_action_outcome(
        "SLACK_LIST_MESSAGES",
        SyntheticOutcome::DropReplyAfterSending,
    );
    let r7_unrev = harness
        .run(
            &session,
            &call_catch(
                "SLACK_LIST_MESSAGES",
                "work",
                json!({ "channel": "C1" }),
                None,
            ),
        )
        .await?;
    let r7_unrev_val = returned_value(&r7_unrev);
    assert_eq!(r7_unrev_val["code"], "host_error", "{r7_unrev}");
    assert_eq!(r7_unrev_val["delivery"], "unknown", "{r7_unrev}");
    assert_eq!(r7_unrev_val["retryable"], false, "{r7_unrev}");
    assert_eq!(run_effects(&r7_unrev), "unknown", "{r7_unrev}");

    synthetic.push_action_outcome(
        "GOOGLECALENDAR_CREATE_EVENT",
        SyntheticOutcome::Http200Failure("partial error".to_owned()),
    );
    let r7_chg = harness
        .run(
            &session,
            &call_catch(
                "GOOGLECALENDAR_CREATE_EVENT",
                "work",
                cal_input("row7"),
                Some("row7"),
            ),
        )
        .await?;
    let r7_chg_val = returned_value(&r7_chg);
    assert_eq!(r7_chg_val["code"], "host_error", "{r7_chg}");
    assert_eq!(r7_chg_val["delivery"], "unknown", "{r7_chg}");
    assert_eq!(r7_chg_val["retryable"], false, "{r7_chg}");
    assert_eq!(run_effects(&r7_chg), "unknown", "{r7_chg}");
    let unresolved = harness
        .run(
            &session,
            &call_catch(
                "GOOGLECALENDAR_CREATE_EVENT",
                "work",
                cal_input("row7"),
                Some("row7"),
            ),
        )
        .await?;
    let unresolved_val = DesktopHarness::run_json(&unresolved);
    assert_eq!(unresolved_val["ok"], true);
    assert_eq!(unresolved_val["value"]["status"], "write_unresolved");
    assert!(unresolved_val["value"]["sentAt"].is_string());

    // Row 8: Reply over 1 MB -> reviewed read: HOST_ERROR narrow the input;
    // unreviewed read & change: done without `data`.
    synthetic.push_action_outcome("GMAIL_FETCH_EMAILS", SyntheticOutcome::OversizeReply);
    let r8_read = harness
        .run(
            &session,
            &call_catch("GMAIL_FETCH_EMAILS", "personal", json!({}), None),
        )
        .await?;
    let r8_read_val = DesktopHarness::run_json(&r8_read);
    assert_eq!(r8_read_val["code"], "host_error");
    assert_eq!(r8_read_val["delivery"], "not_sent");
    assert!(
        r8_read_val["message"]
            .as_str()
            .is_some_and(|m| m.contains("narrow the input")),
        "{r8_read_val}"
    );

    synthetic.push_action_outcome("SLACK_LIST_MESSAGES", SyntheticOutcome::OversizeReply);
    let r8_unrev = harness
        .run(
            &session,
            &call_catch(
                "SLACK_LIST_MESSAGES",
                "work",
                json!({ "channel": "C1" }),
                None,
            ),
        )
        .await?;
    let r8_unrev_val = DesktopHarness::run_json(&r8_unrev);
    assert_eq!(r8_unrev_val["ok"], true);
    assert_eq!(r8_unrev_val["value"], json!({ "status": "done" }));
    assert_eq!(run_effects(&r8_unrev), "done");

    synthetic.push_action_outcome(
        "GOOGLECALENDAR_CREATE_EVENT",
        SyntheticOutcome::OversizeReply,
    );
    let r8_chg = harness
        .run(
            &session,
            &call_catch(
                "GOOGLECALENDAR_CREATE_EVENT",
                "work",
                cal_input("row8"),
                Some("row8"),
            ),
        )
        .await?;
    let r8_chg_val = DesktopHarness::run_json(&r8_chg);
    assert_eq!(r8_chg_val["ok"], true);
    assert_eq!(r8_chg_val["value"], json!({ "status": "done" }));
    assert_eq!(run_effects(&r8_chg), "done");

    harness.shutdown().await;
    Ok(())
}

// =========================================================================
// 4. SDK timeout dropping a change in flight leaves its record `unknown` at once
// =========================================================================

#[tokio::test]
async fn sdk_timeout_dropping_change_in_flight_leaves_unknown_at_once_and_next_call_unresolved()
-> anyhow::Result<()> {
    let (harness, synthetic, billing, session) =
        start_connector_harness(false, ConnectorWaits::default()).await?;
    enable_hosted_connectors(&harness, &billing).await;
    seed_account(
        &harness,
        &synthetic,
        "googlecalendar",
        "work",
        "work@example.test",
        Access::ReadAndChange,
    )
    .await?;

    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    synthetic.push_action_outcome(
        "GOOGLECALENDAR_CREATE_EVENT",
        SyntheticOutcome::Gated {
            started: started.clone(),
            release: release.clone(),
            then: Box::new(SyntheticOutcome::Succeed(json!({ "event_id": "late-1" }))),
        },
    );

    let code = r#"
        return await neo.callConnector({
          action: 'GOOGLECALENDAR_CREATE_EVENT',
          account: 'work',
          key: 'timeout-drop-1',
          input: { summary: 'Dropped', start_datetime: '2026-12-27T19:00:00' }
        });
    "#;

    // Run with a short SDK wall timeout (400 ms); wait until the request is actually in flight.
    let run_fut = harness.run_with_timeout(&session, code, 400);
    let (timed_out, ()) = tokio::join!(run_fut, async {
        let _ = tokio::time::timeout(Duration::from_secs(5), started.notified()).await;
    });
    let timed_out = timed_out?;
    assert_eq!(timed_out["isError"], true, "{timed_out}");
    assert_eq!(run_effects(&timed_out), "unknown", "{timed_out}");

    // Immediately (without waiting 90 s), the ledger row MUST already be `unknown`.
    let writes = harness.state.connectors.list_writes_for_test().await?;
    assert_eq!(writes.len(), 1, "{writes:?}");
    assert_eq!(writes[0].state, WriteRowState::Unknown, "{writes:?}");

    // Immediately running a plain follow-up call answers `write_unresolved` with zero new sends.
    synthetic.clear_requests();
    let followup = harness.run(&session, code).await?;
    let followup_val = DesktopHarness::run_json(&followup);
    assert_eq!(followup_val["status"], "write_unresolved", "{followup_val}");
    assert!(followup_val["sentAt"].is_string(), "{followup_val}");
    assert!(
        !synthetic
            .requests()
            .iter()
            .any(|r| matches!(r, RecordedRequest::Run { .. })),
        "write_unresolved must not send another provider run"
    );

    // The timed-out run's audit child row also recorded `class: change, status: unknown`.
    let detail = fetch_session_detail(&harness, &session).await?;
    let metas = connector_child_metas(&detail)?;
    assert!(
        metas.iter().any(|m| m["method"] == "neo.callConnector"
            && m["class"] == "change"
            && m["status"] == "unknown"
            && m["label"] == "work"),
        "expected dropped change audit row with status=unknown in {metas:?}"
    );

    release.notify_waiters();
    harness.shutdown().await;
    Ok(())
}

// =========================================================================
// 5. Missing `account` and held action (`GOOGLEDRIVE_DOWNLOAD_FILE`) record zero provider requests
// =========================================================================

#[tokio::test]
async fn missing_account_and_held_action_throw_expected_errors_with_zero_provider_requests()
-> anyhow::Result<()> {
    let (harness, synthetic, billing, session) =
        start_connector_harness(false, ConnectorWaits::default()).await?;
    enable_hosted_connectors(&harness, &billing).await;
    seed_account(
        &harness,
        &synthetic,
        "gmail",
        "work",
        "work@example.test",
        Access::Read,
    )
    .await?;
    seed_account(
        &harness,
        &synthetic,
        "gmail",
        "personal",
        "personal@example.test",
        Access::Read,
    )
    .await?;

    // Clear all provider requests (action cache is completely cold!).
    synthetic.clear_requests();

    let missing = harness
        .run(
            &session,
            r#"
            try {
              await neo.callConnector({ action: 'GMAIL_FETCH_EMAILS', input: {} });
              return { ok: true };
            } catch (e) {
              return { ok: false, code: e.code, delivery: e.delivery, message: e.message };
            }
            "#,
        )
        .await?;
    let missing_val = DesktopHarness::run_json(&missing);
    assert_eq!(missing_val["ok"], false);
    assert_eq!(missing_val["code"], "invalid_input", "{missing_val}");
    assert_eq!(missing_val["delivery"], "not_sent", "{missing_val}");
    let msg = missing_val["message"].as_str().unwrap_or_default();
    assert!(
        msg.contains("work") && msg.contains("personal"),
        "missing account error must list labels: {msg}"
    );
    assert!(
        synthetic.requests().is_empty(),
        "missing account must record zero provider requests, got {:?}",
        synthetic.requests()
    );

    // Held action (`GOOGLEDRIVE_DOWNLOAD_FILE`) -> UNSUPPORTED naming it, 0 requests.
    let held = harness
        .run(
            &session,
            r#"
            try {
              await neo.callConnector({
                action: 'GOOGLEDRIVE_DOWNLOAD_FILE',
                account: 'personal',
                input: { fileId: 'drv_1' }
              });
              return { ok: true };
            } catch (e) {
              return { ok: false, code: e.code, delivery: e.delivery, message: e.message };
            }
            "#,
        )
        .await?;
    let held_val = DesktopHarness::run_json(&held);
    assert_eq!(held_val["ok"], false);
    assert_eq!(held_val["code"], "unsupported", "{held_val}");
    assert_eq!(held_val["delivery"], "not_sent", "{held_val}");
    assert!(
        held_val["message"]
            .as_str()
            .is_some_and(|m| m.contains("GOOGLEDRIVE_DOWNLOAD_FILE")),
        "held action refusal must name the action: {held_val}"
    );
    assert!(
        synthetic.requests().is_empty(),
        "held action must record zero provider requests, got {:?}",
        synthetic.requests()
    );

    harness.shutdown().await;
    Ok(())
}

// =========================================================================
// 6. After `neo.beginReadOnly()` a connector call is refused, reviewed read included, 0 requests
// =========================================================================

#[tokio::test]
async fn begin_read_only_refuses_connector_calls_including_reviewed_reads_with_zero_requests()
-> anyhow::Result<()> {
    let (harness, synthetic, billing, session) =
        start_connector_harness(false, ConnectorWaits::default()).await?;
    enable_hosted_connectors(&harness, &billing).await;
    seed_account(
        &harness,
        &synthetic,
        "gmail",
        "personal",
        "personal@example.test",
        Access::Read,
    )
    .await?;
    seed_account(
        &harness,
        &synthetic,
        "googlecalendar",
        "work",
        "work@example.test",
        Access::ReadAndChange,
    )
    .await?;
    synthetic.clear_requests();

    let refused = harness
        .run(
            &session,
            r#"
            await neo.beginReadOnly();
            const out = [];
            for (const args of [
              { action: 'GMAIL_FETCH_EMAILS', account: 'personal', input: {} },
              { action: 'GOOGLECALENDAR_CREATE_EVENT', account: 'work', input: { summary: 'X', start_datetime: '2026-12-27T19:00:00' } },
            ]) {
              try {
                await neo.callConnector(args);
                out.push({ ok: true });
              } catch (e) {
                out.push({ ok: false, code: e.code, delivery: e.delivery });
              }
            }
            return out;
            "#,
        )
        .await?;
    assert_eq!(run_effects(&refused), "none", "{refused}");
    assert_eq!(
        DesktopHarness::run_json(&refused),
        json!([
            { "ok": false, "code": "read_only_run", "delivery": "not_sent" },
            { "ok": false, "code": "read_only_run", "delivery": "not_sent" },
        ])
    );
    assert!(
        synthetic.requests().is_empty(),
        "beginReadOnly refusal must record zero provider requests, got {:?}",
        synthetic.requests()
    );

    harness.shutdown().await;
    Ok(())
}

// =========================================================================
// 7. Provider reply with `$neo` keys reaches script as plain object (no page/element/bytes)
// =========================================================================

#[tokio::test]
async fn provider_reply_with_neo_keys_reaches_script_as_plain_object() -> anyhow::Result<()> {
    let (harness, synthetic, billing, session) =
        start_connector_harness(false, ConnectorWaits::default()).await?;
    enable_hosted_connectors(&harness, &billing).await;
    seed_account(
        &harness,
        &synthetic,
        "gmail",
        "personal",
        "personal@example.test",
        Access::Read,
    )
    .await?;

    // Minimal valid PNG base64 that would become an image content block if `$neo: "bytes"` survived.
    let png_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    synthetic.push_action_outcome(
        "GMAIL_FETCH_EMAILS",
        SyntheticOutcome::Succeed(json!({
            "$neo": "page",
            "tabId": 101,
            "nestedBytes": {
                "$neo": "bytes",
                "base64": png_b64,
                "kept": "yes"
            },
            "nestedElement": {
                "$neo": "element",
                "ref": "e1",
                "text": "plain"
            },
            "nestedBlob": {
                "$neo": "blob",
                "id": "b0",
                "size": 8
            },
            "messages": [{
                "$neo": { "kind": "page", "tabId": 101 },
                "subject": "Ticket ready"
            }]
        })),
    );

    let res = harness
        .run(
            &session,
            r#"
            const reply = await neo.callConnector({
              action: 'GMAIL_FETCH_EMAILS',
              account: 'personal',
              input: { query: 'ticket' }
            });
            const d = reply.data;
            return {
              status: reply.status,
              hasTopNeo: Object.prototype.hasOwnProperty.call(d, '$neo'),
              hasGoto: typeof d.goto !== 'undefined',
              hasBytesNeo: Object.prototype.hasOwnProperty.call(d.nestedBytes, '$neo'),
              isBytesBuffer: (d.nestedBytes instanceof Uint8Array),
              hasElementNeo: Object.prototype.hasOwnProperty.call(d.nestedElement, '$neo'),
              hasClick: typeof d.nestedElement.click !== 'undefined',
              hasBlobNeo: Object.prototype.hasOwnProperty.call(d.nestedBlob, '$neo'),
              hasMsgNeo: Object.prototype.hasOwnProperty.call(d.messages[0], '$neo'),
              kept: d.nestedBytes.kept,
              subject: d.messages[0].subject,
              raw: d,
            };
            "#,
        )
        .await?;
    let val = DesktopHarness::run_json(&res);
    assert_eq!(val["status"], "done", "{val}");
    assert_eq!(val["hasTopNeo"], false, "{val}");
    assert_eq!(val["hasGoto"], false, "{val}");
    assert_eq!(val["hasBytesNeo"], false, "{val}");
    assert_eq!(val["isBytesBuffer"], false, "{val}");
    assert_eq!(val["hasElementNeo"], false, "{val}");
    assert_eq!(val["hasClick"], false, "{val}");
    assert_eq!(val["hasBlobNeo"], false, "{val}");
    assert_eq!(val["hasMsgNeo"], false, "{val}");
    assert_eq!(val["kept"], "yes", "{val}");
    assert_eq!(val["subject"], "Ticket ready", "{val}");
    assert!(
        !contains_key_recursive(&val["raw"], "$neo"),
        "no $neo key may survive: {val}"
    );
    // Returning `raw` from run must not coerce any image blocks in MCP content.
    let blocks = res["content"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("missing content array: {res}"))?;
    assert!(
        blocks.iter().all(|block| block["type"] != "image"),
        "stripped $neo bytes must not produce MCP image blocks: {res}"
    );

    harness.shutdown().await;
    Ok(())
}

// =========================================================================
// 8. `connectAccount` chunk/waiting, Continue -> connected with chosen access,
//    fresh read-only grant (`changes_off`), repeat at once, and cancelled/timed_out/failed
// =========================================================================

#[tokio::test]
async fn connect_account_lifecycle_fresh_read_only_grant_and_terminal_outcomes()
-> anyhow::Result<()> {
    let chunk = Duration::from_millis(350);
    let waits = ConnectorWaits {
        connect_wait_chunk: chunk,
        authorize_poll_interval: Duration::from_millis(20),
        ..ConnectorWaits::default()
    };
    let (harness, synthetic, billing, session) = start_connector_harness(false, waits).await?;
    enable_hosted_connectors(&harness, &billing).await;

    // 1. Agent asks to connect googlecalendar as `work` -> waits chunk then returns `waiting`.
    let t0 = tokio::time::Instant::now();
    let waiting = harness
        .run(
            &session,
            r#"
            return await neo.connectAccount({
              connector: 'googlecalendar',
              label: 'work',
              reason: 'Block the showtime on your work calendar'
            });
            "#,
        )
        .await?;
    assert!(t0.elapsed() >= chunk, "must wait the configured chunk");
    assert_eq!(
        DesktopHarness::run_json(&waiting),
        json!({ "status": "waiting" })
    );

    // Overview shows the open request with harness name (`Claude Code`) and reason.
    let overview = harness.state.connectors.overview(None).await?;
    let open = overview
        .request
        .ok_or_else(|| anyhow::anyhow!("expected open connect request in overview"))?;
    assert_eq!(open.connector, "googlecalendar");
    assert_eq!(open.label, "work");
    assert_eq!(open.asked_by.as_deref(), Some("Claude Code"));
    assert_eq!(
        open.reason.as_deref(),
        Some("Block the showtime on your work calendar")
    );
    let req_id = RequestId::new(open.id.clone());

    // 2. Person confirms with "Can read only" (Access::Read) and synthetic link finishes while
    //    agent joins with a second `connectAccount`.
    synthetic.push_link_outcome(SyntheticLinkOutcome::Finish {
        display: Some("work@example.test".to_owned()),
        confirmed_address: Some("work@example.test".to_owned()),
    });
    let confirm_connectors = harness.state.connectors.clone();
    let confirm_task = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(30)).await;
        confirm_connectors
            .confirm(
                &req_id,
                Confirm::Continue {
                    access: Access::Read,
                    from: Some(TabId(COCKPIT_TAB)),
                },
            )
            .await
    });
    let connected = harness
        .run(
            &session,
            r#"
            return await neo.connectAccount({
              connector: 'googlecalendar',
              label: 'work',
              reason: 'Block the showtime on your work calendar'
            });
            "#,
        )
        .await?;
    confirm_task.await??;
    assert_eq!(
        DesktopHarness::run_json(&connected),
        json!({
            "status": "connected",
            "account": {
                "label": "work",
                "address": "work@example.test",
                "access": "read",
            }
        })
    );

    // 3. Repeat for an already-connected label returns `connected` immediately (well under chunk).
    let repeat_start = tokio::time::Instant::now();
    let repeat = harness
        .run(
            &session,
            r#"return await neo.connectAccount({ connector: 'googlecalendar', label: 'work' });"#,
        )
        .await?;
    assert!(
        repeat_start.elapsed() < chunk,
        "connected repeat must return at once without waiting the chunk (elapsed={:?})",
        repeat_start.elapsed()
    );
    assert_eq!(
        DesktopHarness::run_json(&repeat)["status"],
        "connected",
        "{repeat}"
    );

    // 4. Fresh read-only grant: change as `work` answers `needs_account: changes_off` with nothing sent.
    synthetic.clear_requests();
    let changes_off = harness
        .run(
            &session,
            r#"
            return await neo.callConnector({
              action: 'GOOGLECALENDAR_CREATE_EVENT',
              account: 'work',
              input: { summary: 'Movie', start_datetime: '2026-12-27T19:00:00' }
            });
            "#,
        )
        .await?;
    let changes_off_val = DesktopHarness::run_json(&changes_off);
    assert_eq!(changes_off_val["status"], "needs_account");
    assert_eq!(changes_off_val["reason"], "changes_off");
    assert_eq!(changes_off_val["connector"], "googlecalendar");
    assert_eq!(run_effects(&changes_off), "none");
    assert!(
        !synthetic
            .requests()
            .iter()
            .any(|r| matches!(r, RecordedRequest::Run { .. })),
        "changes_off must send no provider run request"
    );

    // 5. `cancelled` outcome: person clicks Not now / Cancel.
    let _ = harness
        .run(
            &session,
            r#"return await neo.connectAccount({ connector: 'gmail', label: 'cancel-me' });"#,
        )
        .await?;
    let open_cancel = harness
        .state
        .connectors
        .overview(None)
        .await?
        .request
        .ok_or_else(|| anyhow::anyhow!("expected open request for cancel-me"))?;
    harness
        .state
        .connectors
        .cancel(&RequestId::new(open_cancel.id))
        .await?;
    let cancelled = harness
        .run(
            &session,
            r#"return await neo.connectAccount({ connector: 'gmail', label: 'cancel-me' });"#,
        )
        .await?;
    assert_eq!(
        DesktopHarness::run_json(&cancelled),
        json!({ "status": "cancelled" })
    );

    // 6. `timed_out` outcome: provider reports link Expired.
    synthetic.push_link_outcome(SyntheticLinkOutcome::Expire);
    let _ = harness
        .run(
            &session,
            r#"return await neo.connectAccount({ connector: 'gmail', label: 'expire-me' });"#,
        )
        .await?;
    let open_expire = harness
        .state
        .connectors
        .overview(None)
        .await?
        .request
        .ok_or_else(|| anyhow::anyhow!("expected open request for expire-me"))?;
    let expire_id = RequestId::new(open_expire.id);
    let exp_conn = harness.state.connectors.clone();
    let exp_task = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        exp_conn
            .confirm(
                &expire_id,
                Confirm::Continue {
                    access: Access::Read,
                    from: Some(TabId(COCKPIT_TAB)),
                },
            )
            .await
    });
    let timed_out = harness
        .run(
            &session,
            r#"return await neo.connectAccount({ connector: 'gmail', label: 'expire-me' });"#,
        )
        .await?;
    exp_task.await??;
    assert_eq!(
        DesktopHarness::run_json(&timed_out),
        json!({ "status": "timed_out" })
    );

    // 7. `failed` outcome: provider reports link Failed.
    synthetic.push_link_outcome(SyntheticLinkOutcome::Fail);
    let _ = harness
        .run(
            &session,
            r#"return await neo.connectAccount({ connector: 'gmail', label: 'fail-me' });"#,
        )
        .await?;
    let open_fail = harness
        .state
        .connectors
        .overview(None)
        .await?
        .request
        .ok_or_else(|| anyhow::anyhow!("expected open request for fail-me"))?;
    let fail_id = RequestId::new(open_fail.id);
    let fail_conn = harness.state.connectors.clone();
    let fail_task = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        fail_conn
            .confirm(
                &fail_id,
                Confirm::Continue {
                    access: Access::Read,
                    from: Some(TabId(COCKPIT_TAB)),
                },
            )
            .await
    });
    let failed = harness
        .run(
            &session,
            r#"return await neo.connectAccount({ connector: 'gmail', label: 'fail-me' });"#,
        )
        .await?;
    fail_task.await??;
    assert_eq!(
        DesktopHarness::run_json(&failed),
        json!({ "status": "failed" })
    );

    harness.shutdown().await;
    Ok(())
}

// =========================================================================
// 9. While authorizing, consent tab is hidden from pages, activeTab, listings, recentHistory
// =========================================================================

#[tokio::test]
async fn consent_tab_stays_hidden_across_pages_active_tab_listings_and_recent_history()
-> anyhow::Result<()> {
    let waits = ConnectorWaits {
        connect_wait_chunk: Duration::from_millis(80),
        authorize_poll_interval: Duration::from_millis(50),
        ..ConnectorWaits::default()
    };
    let (harness, synthetic, billing, session) = start_connector_harness(false, waits).await?;
    enable_hosted_connectors(&harness, &billing).await;

    // Keep the link pending (`Abandon`) so the consent tab remains open while we inspect.
    synthetic.push_link_outcome(SyntheticLinkOutcome::Abandon);

    let waiting = harness
        .run(
            &session,
            r#"
            return await neo.connectAccount({
              connector: 'gmail',
              label: 'auth-hidden',
              reason: 'Verify hidden consent tab'
            });
            "#,
        )
        .await?;
    assert_eq!(
        DesktopHarness::run_json(&waiting),
        json!({ "status": "waiting" })
    );

    let open = harness
        .state
        .connectors
        .overview(None)
        .await?
        .request
        .ok_or_else(|| anyhow::anyhow!("expected open connect request"))?;
    let req_id = RequestId::new(open.id);
    harness
        .state
        .connectors
        .confirm(
            &req_id,
            Confirm::Continue {
                access: Access::Read,
                from: Some(TabId(COCKPIT_TAB)),
            },
        )
        .await?;

    // Confirm a host-reserved consent tab is open and capture its exact consent URL from CDP world.
    let (consent_tab_id, consent_url) = {
        let world = harness
            .cdp
            .world
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let consent = world
            .tabs
            .iter()
            .find(|t| t.url.contains("connect.composio.dev"))
            .ok_or_else(|| {
                let urls: Vec<&str> = world.tabs.iter().map(|t| t.url.as_str()).collect();
                anyhow::anyhow!("expected open consent tab in {urls:?}")
            })?;
        (consent.tab_id, consent.url.clone())
    };
    assert!(
        harness.state.neo.is_host_reserved(TabId(consent_tab_id)),
        "consent tab {consent_tab_id} must be host-reserved in NeoEngine"
    );

    // Seed browser history with both the consent URL and a normal page URL.
    harness
        .cdp
        .add_history_entry(&consent_url, "Composio Sign-In");
    harness
        .cdp
        .add_history_entry("https://visible.example.test/home", "Visible Page");

    let snapshot = harness
        .run(
            &session,
            r#"
            return {
              pages: context.pages().map(p => ({ tabId: p.tabId, url: p.url() })),
              activeTab: (await neo.activeTab()).tab,
              windows: (await neo.listWindows()).windows,
              groups: (await neo.listTabGroups()).groups,
              history: (await neo.recentHistory({})).entries.map(e => e.url),
            };
            "#,
        )
        .await?;
    let snap = DesktopHarness::run_json(&snapshot);
    let serialized = snap.to_string();

    assert!(
        !serialized.contains("connect.composio.dev"),
        "consent URL must not appear in any listing or history: {snap}"
    );
    assert!(
        !snap["pages"]
            .as_array()
            .is_some_and(|pages| pages.iter().any(|p| p["tabId"] == consent_tab_id)),
        "consent tab must be absent from context.pages(): {snap}"
    );
    assert!(
        snap["activeTab"].is_null() || snap["activeTab"]["tabId"] != consent_tab_id,
        "consent tab must be absent from neo.activeTab: {snap}"
    );
    let win10 = snap["windows"]
        .as_array()
        .and_then(|wins| wins.iter().find(|w| w["windowId"] == 10))
        .ok_or_else(|| anyhow::anyhow!("window 10 missing: {snap}"))?;
    assert_ne!(
        win10["activeTabId"], consent_tab_id,
        "listWindows must omit reserved consent tab as activeTabId: {win10}"
    );
    let history = snap["history"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("history missing: {snap}"))?;
    assert!(
        history
            .iter()
            .any(|u| u == "https://visible.example.test/home"),
        "normal history entry must remain visible: {snap}"
    );
    assert!(
        !history.iter().any(|u| u == &consent_url),
        "consent URL must be filtered from neo.recentHistory: {snap}"
    );

    // Cleanly cancel the open request and verify the consent tab closes.
    harness.state.connectors.cancel(&req_id).await?;
    harness.shutdown().await;
    Ok(())
}

// =========================================================================
// 10. A saved flow that names a connector method is refused (static + runtime)
// =========================================================================

#[tokio::test]
async fn saved_flow_naming_connector_method_is_refused() -> anyhow::Result<()> {
    let (harness, synthetic, billing, session) =
        start_connector_harness(true, ConnectorWaits::default()).await?;
    enable_hosted_connectors(&harness, &billing).await;
    seed_account(
        &harness,
        &synthetic,
        "gmail",
        "personal",
        "personal@example.test",
        Access::Read,
    )
    .await?;

    let name = "neo-connector-flow";
    let save_steps = harness
        .run(
            &session,
            &format!(
                r#"return await neo.saveSkill({{ name: '{name}', description: 'Test flow', steps: ['Read mail.'] }});"#
            ),
        )
        .await?;
    assert!(
        DesktopHarness::run_json(&save_steps)
            .as_str()
            .is_some_and(|s| s.starts_with("saved skill")),
        "{save_steps}"
    );

    // 1. Static check refuses submitting any saved flow that names any of the three connector methods.
    for expr in [
        "neo.searchConnectors({})",
        "neo.callConnector({ action: 'GMAIL_FETCH_EMAILS', account: 'personal', input: {} })",
        "neo.connectAccount({ connector: 'gmail', label: 'personal' })",
    ] {
        let candidate = json!({
            "name": name,
            "effects": "read",
            "inputs": { "q": "string" },
            "output": { "ok": "boolean" },
            "examples": [{ "q": "a" }, { "q": "b" }, { "q": "c" }],
            "flow": [{ "step": 1, "fn": format!("async ({{ neo }}) => {{ await {expr}; return {{ ok: true }}; }}") }]
        });
        let reply = harness
            .run(
                &session,
                &format!("return await neo.saveSkill({candidate});"),
            )
            .await?;
        let text = DesktopHarness::run_json(&reply)
            .as_str()
            .unwrap_or_default()
            .to_owned();
        assert!(
            text.contains("G1 static") && text.contains("not available inside saved flows"),
            "saved flow naming `{expr}` must be refused statically: {reply}"
        );
    }

    // 2. Runtime defense in depth: even a flow written directly to disk cannot call a connector method.
    let runtime_skill = "neo-connector-disk-flow";
    harness
        .state
        .skills
        .create(CreateSkill {
            name: runtime_skill.to_owned(),
            description: "Disk flow".to_owned(),
            site: None,
            steps: vec!["Run step.".to_owned()],
            learned_notes: vec![],
            origin: SkillOrigin::Agent,
            source_session_id: None,
        })
        .await?;
    let doc = store::parse(&format!(
        "---\nname: {runtime_skill}\ndialect: playwright\nflowVersion: 2\neffects: read\n---\n### step 1\n```js\nasync ({{ neo }}) => await neo.callConnector({{ action: 'GMAIL_FETCH_EMAILS', account: 'personal', input: {{}} }})\n```\n"
    ))
    .map_err(anyhow::Error::msg)?;
    store::write(&harness.state.skills.skill_dir(runtime_skill), &doc)?;
    harness
        .state
        .skills
        .put_flow_row(flow::new_row(runtime_skill, FlowStatus::Verified))
        .await?;

    synthetic.clear_requests();
    let ran = harness
        .run(
            &session,
            &format!(r#"return await neo.runSkill({{ name: '{runtime_skill}' }});"#),
        )
        .await?;
    let ran_val = DesktopHarness::run_json(&ran);
    assert_ne!(
        ran_val["status"], "done",
        "saved flow calling neo.callConnector must not succeed: {ran_val}"
    );
    assert!(
        synthetic.requests().is_empty(),
        "saved flow must never reach connector provider: {:?}",
        synthetic.requests()
    );

    harness.shutdown().await;
    Ok(())
}

// =========================================================================
// 11. Audit rows cover every design §11 class/status pair and leak ZERO canaries or 16-key replies
// =========================================================================

#[tokio::test]
async fn audit_rows_cover_all_design_11_pairs_and_leak_no_canaries_or_16_reply_keys()
-> anyhow::Result<()> {
    let logs = captured_server_logs();

    let waits = ConnectorWaits {
        account_list_ttl: Duration::ZERO,
        connect_wait_chunk: Duration::from_millis(80),
        authorize_poll_interval: Duration::from_millis(20),
        ..ConnectorWaits::default()
    };
    let (harness, synthetic, billing, session) = start_connector_harness(false, waits).await?;
    enable_hosted_connectors(&harness, &billing).await;

    // Plant canary addresses on local/synthetic accounts.
    let addr_canary_personal = "CANARY_ADDR_PERSONAL_991@example.test";
    let addr_canary_work = "CANARY_ADDR_WORK_992@example.test";
    seed_account(
        &harness,
        &synthetic,
        "gmail",
        "personal",
        addr_canary_personal,
        Access::Read,
    )
    .await?;
    seed_account(
        &harness,
        &synthetic,
        "slack",
        "work",
        addr_canary_work,
        Access::ReadAndChange,
    )
    .await?;
    seed_account(
        &harness,
        &synthetic,
        "googlecalendar",
        "work",
        addr_canary_work,
        Access::ReadAndChange,
    )
    .await?;

    // Planted canaries in inputs, results (including 16 top-level keys!), queries, and reasons.
    let input_canary_query = "CANARY_SEARCH_QUERY_101";
    let input_canary_body = "CANARY_ACTION_INPUT_102";
    let input_canary_key = "CANARY_IDEMPOTENCY_KEY_103";
    let input_canary_reason = "CANARY_CONNECT_REASON_104";
    let input_canary_unknown_action = "CANARY_UNKNOWN_ACTION_105";
    let result_canary_val = "CANARY_PROVIDER_RESULT_106";

    let mut sixteen_key_reply = serde_json::Map::new();
    let mut sixteen_keys = Vec::new();
    for i in 1..=16 {
        let key = format!("CANARY_TOP_KEY_{i:02}");
        sixteen_key_reply.insert(key.clone(), json!(format!("{result_canary_val}_{i:02}")));
        sixteen_keys.push(key);
    }

    // 1. Search (done) with canary query.
    let _ = harness
        .run(
            &session,
            &format!(r#"return await neo.searchConnectors({{ query: '{input_canary_query}' }});"#),
        )
        .await?;

    // 2. Search (failed) when provider accounts fail.
    synthetic.push_accounts_outcome(Err(ProviderError::NotSent("offline".to_owned())));
    let _ = harness
        .run(
            &session,
            &format!(
                r#"try {{ await neo.searchConnectors({{ query: '{input_canary_query}' }}); }} catch {{ return 'err'; }}"#
            ),
        )
        .await?;

    // 3. Reviewed read (done) returning a 16-top-level-key canary reply.
    synthetic.push_action_outcome(
        "GMAIL_FETCH_EMAILS",
        SyntheticOutcome::Succeed(Value::Object(sixteen_key_reply)),
    );
    let _ = harness
        .run(
            &session,
            &format!(
                r#"return await neo.callConnector({{ action: 'GMAIL_FETCH_EMAILS', account: 'personal', input: {{ query: '{input_canary_body}' }} }});"#
            ),
        )
        .await?;

    // 4. Unreviewed read (done).
    let _ = harness
        .run(
            &session,
            &format!(
                r#"return await neo.callConnector({{ action: 'SLACK_LIST_MESSAGES', account: 'work', input: {{ channel: '{input_canary_body}' }} }});"#
            ),
        )
        .await?;

    // 5. Change (done) + repeat (already_done).
    let change_code = format!(
        r#"return await neo.callConnector({{
          action: 'GOOGLECALENDAR_CREATE_EVENT',
          account: 'work',
          key: '{input_canary_key}',
          input: {{ summary: '{input_canary_body}', start_datetime: '2026-12-27T19:00:00' }}
        }});"#
    );
    let _ = harness.run(&session, &change_code).await?;
    let _ = harness.run(&session, &change_code).await?;

    // 6. Refusal with known class & label (schema mismatch on change).
    let _ = harness
        .run(
            &session,
            r#"try { await neo.callConnector({ action: 'GOOGLECALENDAR_CREATE_EVENT', account: 'work', input: { summary: 999 } }); } catch { return 'refused'; }"#,
        )
        .await?;

    // 7. Refusal BEFORE account or class is known (unknown action + missing account).
    let _ = harness
        .run(
            &session,
            &format!(
                r#"try {{ await neo.callConnector({{ action: '{input_canary_unknown_action}', account: 'work', input: {{}} }}); }} catch {{ return 'unknown_action'; }}"#
            ),
        )
        .await?;
    let _ = harness
        .run(
            &session,
            r#"try { await neo.callConnector({ action: 'GMAIL_FETCH_EMAILS', input: {} }); } catch { return 'no_account'; }"#,
        )
        .await?;

    // 8. Failed read (reviewed read hitting Http200Failure).
    synthetic.push_action_outcome(
        "GMAIL_FETCH_EMAILS",
        SyntheticOutcome::Http200Failure("read failed".to_owned()),
    );
    let _ = harness
        .run(
            &session,
            r#"try { await neo.callConnector({ action: 'GMAIL_FETCH_EMAILS', account: 'personal', input: {} }); } catch { return 'failed_read'; }"#,
        )
        .await?;

    // 9. Uncertain send (change hitting Http200Failure) -> `unknown`, then repeat -> `write_unresolved`.
    synthetic.push_action_outcome(
        "GOOGLECALENDAR_CREATE_EVENT",
        SyntheticOutcome::Http200Failure("uncertain send".to_owned()),
    );
    let uncertain_code = format!(
        r#"try {{ return await neo.callConnector({{
          action: 'GOOGLECALENDAR_CREATE_EVENT',
          account: 'work',
          key: 'uncertain-audit-1',
          input: {{ summary: '{input_canary_body}', start_datetime: '2026-12-28T10:00:00' }}
        }}); }} catch {{ return 'uncertain'; }}"#
    );
    let _ = harness.run(&session, &uncertain_code).await?;
    let _ = harness.run(&session, &uncertain_code).await?;

    // 10. Needs account (`not_connected` on change).
    let _ = harness
        .run(
            &session,
            r#"return await neo.callConnector({ action: 'GOOGLECALENDAR_CREATE_EVENT', account: 'other', input: { summary: 'x', start_datetime: '2026-12-28T10:00:00' } });"#,
        )
        .await?;

    // 11. Connect ask (`waiting`) with canary reason, then a competing connect ask (`busy`).
    let _ = harness
        .run(
            &session,
            &format!(
                r#"return await neo.connectAccount({{ connector: 'gmail', label: 'audit-ask', reason: '{input_canary_reason}' }});"#
            ),
        )
        .await?;
    let _ = harness
        .run(
            &session,
            &format!(
                r#"try {{ await neo.connectAccount({{ connector: 'slack', label: 'other-ask', reason: '{input_canary_reason}' }}); }} catch {{ return 'busy'; }}"#
            ),
        )
        .await?;

    // Fetch the session detail through the REAL HTTP route `GET /api/v1/sessions/{session_id}`.
    let detail = fetch_session_detail(&harness, &session).await?;
    let metas = connector_child_metas(&detail)?;
    assert!(metas.len() >= 14, "expected all connector rows: {metas:#?}");

    // Every connector child row's resultMeta must contain ONLY the exact design §11 allow-list.
    let allowed: BTreeSet<&str> = ALLOWED_AUDIT_KEYS.iter().copied().collect();
    for meta in &metas {
        let obj = meta
            .as_object()
            .ok_or_else(|| anyhow::anyhow!("resultMeta not object: {meta}"))?;
        assert!(
            obj.get("method").and_then(Value::as_str).is_some(),
            "{meta}"
        );
        assert!(
            obj.get("status").and_then(Value::as_str).is_some(),
            "{meta}"
        );
        assert!(
            obj.get("durationMs").and_then(Value::as_i64).is_some(),
            "{meta}"
        );
        for key in obj.keys() {
            assert!(
                allowed.contains(key.as_str()),
                "unexpected key `{key}` in connector resultMeta: {meta}"
            );
        }
        if obj.get("status").and_then(Value::as_str) != Some("needs_account") {
            assert!(
                obj.get("reason").is_none(),
                "`reason` may appear only with status=needs_account: {meta}"
            );
        }
    }

    // Verify EVERY required (method, class, status) pair from Design §11 & BOSM-39/result.md.
    let has = |pred: &dyn Fn(&Value) -> bool| metas.iter().any(pred);
    assert!(
        has(&|m| m["method"] == "neo.searchConnectors" && m["status"] == "done"),
        "missing search done: {metas:#?}"
    );
    assert!(
        has(&|m| m["method"] == "neo.searchConnectors"
            && matches!(m["status"].as_str(), Some("failed" | "refused"))),
        "missing search failed/refused: {metas:#?}"
    );
    assert!(
        has(&|m| m["method"] == "neo.callConnector"
            && m["connector"] == "gmail"
            && m["connectorName"] == "Gmail"
            && m["action"] == "GMAIL_FETCH_EMAILS"
            && m["actionTitle"] == "Fetch emails"
            && m["label"] == "personal"
            && m["class"] == "read"
            && m["status"] == "done"),
        "missing reviewed read done: {metas:#?}"
    );
    assert!(
        has(&|m| m["method"] == "neo.callConnector"
            && m["connector"] == "slack"
            && m["connectorName"] == "Slack"
            && m["label"] == "work"
            && m["class"] == "unreviewed_read"
            && m["status"] == "done"),
        "missing unreviewed read done: {metas:#?}"
    );
    assert!(
        has(&|m| m["method"] == "neo.callConnector"
            && m["connector"] == "googlecalendar"
            && m["connectorName"] == "Google Calendar"
            && m["action"] == "GOOGLECALENDAR_CREATE_EVENT"
            && m["actionTitle"] == "Create event"
            && m["label"] == "work"
            && m["class"] == "change"
            && m["status"] == "done"),
        "missing change done: {metas:#?}"
    );
    assert!(
        has(&|m| m["method"] == "neo.callConnector"
            && m["class"] == "change"
            && m["status"] == "already_done"),
        "missing already_done: {metas:#?}"
    );
    assert!(
        has(&|m| m["method"] == "neo.callConnector"
            && m["class"] == "change"
            && m["label"] == "work"
            && m["status"] == "refused"),
        "missing refused change with class+label: {metas:#?}"
    );
    assert!(
        has(&|m| m["method"] == "neo.callConnector"
            && m.get("class").is_none()
            && m.get("label").is_none()
            && m["status"] == "refused"),
        "missing refused call omitting unknown class/label: {metas:#?}"
    );
    assert!(
        has(&|m| m["method"] == "neo.callConnector"
            && m["class"] == "read"
            && m["label"] == "personal"
            && m["status"] == "failed"),
        "missing failed reviewed read: {metas:#?}"
    );
    assert!(
        has(&|m| m["method"] == "neo.callConnector"
            && m["class"] == "change"
            && m["label"] == "work"
            && m["status"] == "unknown"),
        "missing uncertain send (unknown): {metas:#?}"
    );
    assert!(
        has(&|m| m["method"] == "neo.callConnector"
            && m["class"] == "change"
            && m["label"] == "work"
            && m["status"] == "write_unresolved"),
        "missing write_unresolved: {metas:#?}"
    );
    assert!(
        has(&|m| m["method"] == "neo.callConnector"
            && m["class"] == "change"
            && m["status"] == "needs_account"
            && m["reason"] == "not_connected"),
        "missing needs_account: {metas:#?}"
    );
    assert!(
        has(&|m| m["method"] == "neo.connectAccount"
            && m["connector"] == "gmail"
            && m["connectorName"] == "Gmail"
            && m["label"] == "audit-ask"
            && m["status"] == "waiting"),
        "missing connect waiting: {metas:#?}"
    );
    assert!(
        has(&|m| m["method"] == "neo.connectAccount" && m["status"] == "busy"),
        "missing connect busy: {metas:#?}"
    );

    // Planted canaries and all 16 top-level reply keys must appear in NO child row,
    // in NO stored metadata returned by the sessions route, and in NO log line.
    let session_json = detail.to_string();
    let captured_logs = logs.text();
    assert!(
        !captured_logs.is_empty(),
        "expected server tracing logs to be captured"
    );
    let mut all_canaries: Vec<&str> = vec![
        addr_canary_personal,
        addr_canary_work,
        input_canary_query,
        input_canary_body,
        input_canary_key,
        input_canary_reason,
        input_canary_unknown_action,
        result_canary_val,
    ];
    for key in &sixteen_keys {
        all_canaries.push(key.as_str());
    }
    for canary in all_canaries {
        assert!(
            !session_json.contains(canary),
            "canary `{canary}` leaked into GET /api/v1/sessions response: {session_json}"
        );
        assert!(
            !captured_logs.contains(canary),
            "canary `{canary}` leaked into tracing logs: {captured_logs}"
        );
    }

    harness.shutdown().await;
    Ok(())
}

// =========================================================================
// 12. Ticket 08: File reads through real `run`, canary silence, failure modes,
//     and later `setInputFiles` on a local test page
// =========================================================================

#[tokio::test]
async fn file_read_saves_attachment_hides_canary_and_attaches_via_set_input_files()
-> anyhow::Result<()> {
    let logs = captured_server_logs();
    let waits = ConnectorWaits {
        account_list_ttl: Duration::ZERO,
        ..ConnectorWaits::default()
    };
    let (harness, synthetic, billing, session) = start_connector_harness(false, waits).await?;
    enable_hosted_connectors(&harness, &billing).await;
    seed_account(
        &harness,
        &synthetic,
        "gmail",
        "personal",
        "reader@example.test",
        Access::Read,
    )
    .await?;

    // Local test page serving an upload form with `<input type="file" id="ticket-upload">`.
    let upload_router = axum::Router::new().route(
        "/upload",
        axum::routing::get(|| async {
            axum::response::Html(
                "<!doctype html><html><body><form><input type=\"file\" id=\"ticket-upload\"></form></body></html>",
            )
        }),
    );
    let upload_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let upload_addr = upload_listener.local_addr()?;
    let upload_url = format!("http://{upload_addr}/upload");
    let upload_server = tokio::spawn(async move {
        let _ = axum::serve(upload_listener, upload_router).await;
    });
    // Confirm the local test page is live and serves the file input.
    let page_html = harness.http.get(&upload_url).send().await?.text().await?;
    assert!(page_html.contains("id=\"ticket-upload\""));

    {
        let mut world = harness
            .cdp
            .world
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        world.upload = Some(UploadFixture {
            expected_selector: Some("ticket-upload".to_owned()),
            attached: Vec::new(),
        });
    }

    let canary_link =
        format!("https://{DEFAULT_FILE_HOST}/projects/pr_1/ticket?sig=CANARY_RUN_SIGNED_LINK_8080");
    let scripted_bytes = b"%PDF-1.4\nShowtime 19:00 Row G Seat 12\n%%EOF\n".to_vec();
    synthetic.register_file(&url::Url::parse(&canary_link)?, scripted_bytes.clone());

    // Pre-seed a file on disk to prove saving never overwrites an existing file.
    let downloads_dir = harness.downloads_dir();
    std::fs::create_dir_all(&downloads_dir)?;
    let existing_file = downloads_dir.join("existing.pdf");
    std::fs::write(&existing_file, b"KEEP-EXISTING-BYTES")?;

    // 1. Single file read on a read-only account -> saves file, drops link, reports effects "none".
    synthetic.push_action_outcome(
        "GMAIL_GET_ATTACHMENT",
        SyntheticOutcome::Succeed(json!({
            "file": {
                "name": "ticket.pdf",
                "mimetype": "application/pdf",
                "s3url": canary_link,
            },
            "raw_canary": "CANARY_RUN_RAW_EXTRA_8080",
        })),
    );
    let first = harness
        .run(
            &session,
            r#"
            return await neo.callConnector({
              action: 'GMAIL_GET_ATTACHMENT',
              account: 'personal',
              input: { message_id: 'msg_1', attachment_id: 'att_1', file_name: 'ticket.pdf' }
            });
            "#,
        )
        .await?;
    let first_val = returned_value(&first);
    assert_eq!(first_val["status"], "done", "{first_val}");
    assert!(first_val.get("note").is_none(), "{first_val}");
    let saved_file = &first_val["data"]["file"];
    assert_eq!(saved_file["name"], "ticket.pdf", "{first_val}");
    assert_eq!(saved_file["type"], "application/pdf", "{first_val}");
    assert_eq!(saved_file["bytes"], scripted_bytes.len(), "{first_val}");
    let saved_path = saved_file["path"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("missing saved path: {first_val}"))?
        .to_owned();
    assert_eq!(
        std::path::Path::new(&saved_path).parent(),
        Some(downloads_dir.as_path())
    );
    assert_eq!(std::fs::read(&saved_path)?, scripted_bytes);
    assert_eq!(run_effects(&first), "none", "{first}");
    let first_ops = harness
        .state
        .neo
        .trace_operations_for_test(&run_id(&first)?)
        .await;
    let first_calls: Vec<_> = first_ops
        .iter()
        .filter(|op| op.name == "neo.callConnector")
        .collect();
    assert_eq!(first_calls.len(), 1);
    assert_eq!(first_calls[0].delivery, Some(Delivery::NotSent));
    assert!(
        harness
            .state
            .connectors
            .list_writes_for_test()
            .await?
            .is_empty()
    );

    // 2. Calling twice + cleaning hostile name + avoiding overwrite in a single run -> effects "none".
    synthetic.push_action_outcome(
        "GMAIL_GET_ATTACHMENT",
        SyntheticOutcome::Succeed(json!({
            "file": {
                "name": "ticket.pdf",
                "mimetype": "application/pdf",
                "s3url": canary_link,
            }
        })),
    );
    synthetic.push_action_outcome(
        "GMAIL_GET_ATTACHMENT",
        SyntheticOutcome::Succeed(json!({
            "file": {
                "name": "../../escape/.hidden\u{0007}bad.pdf",
                "mimetype": "application/pdf",
                "s3url": canary_link,
            }
        })),
    );
    synthetic.push_action_outcome(
        "GMAIL_GET_ATTACHMENT",
        SyntheticOutcome::Succeed(json!({
            "file": {
                "name": "existing.pdf",
                "mimetype": "application/pdf",
                "s3url": canary_link,
            }
        })),
    );
    let batch = harness
        .run(
            &session,
            r#"
            const a = await neo.callConnector({
              action: 'GMAIL_GET_ATTACHMENT',
              account: 'personal',
              input: { message_id: 'msg_1', attachment_id: 'att_1', file_name: 'ticket.pdf' }
            });
            const b = await neo.callConnector({
              action: 'GMAIL_GET_ATTACHMENT',
              account: 'personal',
              input: { message_id: 'msg_2', attachment_id: 'att_2', file_name: 'bad.pdf' }
            });
            const c = await neo.callConnector({
              action: 'GMAIL_GET_ATTACHMENT',
              account: 'personal',
              input: { message_id: 'msg_3', attachment_id: 'att_3', file_name: 'existing.pdf' }
            });
            return { a, b, c };
            "#,
        )
        .await?;
    let batch_val = returned_value(&batch);
    assert_eq!(run_effects(&batch), "none", "{batch}");
    let second_path = batch_val["a"]["data"]["file"]["path"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("missing second path: {batch_val}"))?;
    assert_ne!(saved_path, second_path);
    assert_eq!(batch_val["a"]["data"]["file"]["name"], "ticket-2.pdf");
    assert_eq!(std::fs::read(second_path)?, scripted_bytes);

    let cleaned_name = batch_val["b"]["data"]["file"]["name"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("missing cleaned name: {batch_val}"))?;
    let cleaned_path = batch_val["b"]["data"]["file"]["path"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("missing cleaned path: {batch_val}"))?;
    assert!(!cleaned_name.starts_with('.'));
    assert!(!cleaned_name.contains(".."));
    assert!(!cleaned_name.contains('/'));
    assert!(!cleaned_name.chars().any(char::is_control));
    assert_eq!(
        std::path::Path::new(cleaned_path).parent(),
        Some(downloads_dir.as_path())
    );
    assert_eq!(std::fs::read(cleaned_path)?, scripted_bytes);

    assert_eq!(batch_val["c"]["data"]["file"]["name"], "existing-2.pdf");
    assert_eq!(std::fs::read(&existing_file)?, b"KEEP-EXISTING-BYTES");

    // 3. Later `setInputFiles` with the returned `path` attaches the file on the local test page.
    let attach_code = format!(
        r#"
        const page = await context.newPage();
        await page.goto({url});
        await page.locator('#ticket-upload').setInputFiles({path});
        return {{ attached: true }};
        "#,
        url = serde_json::to_string(&upload_url)?,
        path = serde_json::to_string(&saved_path)?,
    );
    let attached = harness.run(&session, &attach_code).await?;
    assert_eq!(
        returned_value(&attached),
        json!({ "attached": true }),
        "setInputFiles with returned path must succeed: {attached}"
    );
    {
        let world = harness
            .cdp
            .world
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fixture = world
            .upload
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("upload fixture missing"))?;
        assert_eq!(fixture.attached.len(), 1);
        assert_eq!(fixture.attached[0].0, saved_path);
        assert_eq!(fixture.attached[0].1, scripted_bytes);
    }

    // Negative control: a file OUTSIDE `downloads_dir` is refused by `FileAccess` (`files.readDirs`).
    let outside_dir = tempfile::tempdir()?;
    let outside_file = outside_dir.path().join("outside.pdf");
    std::fs::write(&outside_file, b"OUTSIDE-READ-DIRS")?;
    let outside_code = format!(
        r#"
        const page = await context.newPage();
        await page.goto({url});
        try {{
          await page.locator('#ticket-upload').setInputFiles({path});
          return {{ ok: true }};
        }} catch (e) {{
          return {{ ok: false, code: e.code, message: e.message }};
        }}
        "#,
        url = serde_json::to_string(&upload_url)?,
        path = serde_json::to_string(&outside_file.to_string_lossy())?,
    );
    let denied = harness.run(&session, &outside_code).await?;
    let denied_val = returned_value(&denied);
    assert_eq!(denied_val["ok"], false, "{denied_val}");
    assert_eq!(denied_val["code"], "invalid_input", "{denied_val}");

    // 4. Non-FILE_READS action returning a file-like shape is untouched; HELD action refused by name.
    let untouched_url = format!("https://{DEFAULT_FILE_HOST}/projects/pr_1/plain-link.pdf");
    synthetic.push_action_outcome(
        "GMAIL_FETCH_EMAILS",
        SyntheticOutcome::Succeed(json!({
            "file": { "name": "plain.pdf", "mimetype": "application/pdf", "s3url": untouched_url }
        })),
    );
    synthetic.clear_requests();
    let plain = harness
        .run(
            &session,
            r#"
            const read = await neo.callConnector({
              action: 'GMAIL_FETCH_EMAILS',
              account: 'personal',
              input: {}
            });
            let heldErr = null;
            try {
              await neo.callConnector({
                action: 'GOOGLEDRIVE_DOWNLOAD_FILE',
                account: 'personal',
                input: { fileId: 'drv_1' }
              });
            } catch (e) {
              heldErr = { code: e.code, delivery: e.delivery, message: e.message };
            }
            return { read, heldErr };
            "#,
        )
        .await?;
    let plain_val = returned_value(&plain);
    assert_eq!(
        plain_val["read"]["data"]["file"]["s3url"],
        json!(untouched_url)
    );
    assert_eq!(plain_val["heldErr"]["code"], "unsupported");
    assert_eq!(plain_val["heldErr"]["delivery"], "not_sent");
    assert!(
        plain_val["heldErr"]["message"]
            .as_str()
            .is_some_and(|m| m.contains("GOOGLEDRIVE_DOWNLOAD_FILE")),
        "{plain_val}"
    );
    assert!(
        !synthetic
            .requests()
            .iter()
            .any(|r| matches!(r, RecordedRequest::FetchFile { .. })),
        "non-FILE_READS action must not fetch files"
    );

    // 5. Audit rows & server logs: canary link appears nowhere, and audit meta respects §11 allow-list.
    let detail = fetch_session_detail(&harness, &session).await?;
    let metas = connector_child_metas(&detail)?;
    let allowed: BTreeSet<&str> = ALLOWED_AUDIT_KEYS.iter().copied().collect();
    for meta in &metas {
        let obj = meta
            .as_object()
            .ok_or_else(|| anyhow::anyhow!("resultMeta not object: {meta}"))?;
        for key in obj.keys() {
            assert!(
                allowed.contains(key.as_str()),
                "unexpected key `{key}` in resultMeta: {meta}"
            );
        }
    }
    assert!(
        metas.iter().any(|m| m["method"] == "neo.callConnector"
            && m["action"] == "GMAIL_GET_ATTACHMENT"
            && m["class"] == "read"
            && m["status"] == "done"),
        "missing GMAIL_GET_ATTACHMENT audit row: {metas:#?}"
    );

    let all_outputs = format!("{first}{batch}{detail}");
    let captured_logs = logs.text();
    for canary in [
        "CANARY_RUN_SIGNED_LINK_8080",
        "CANARY_RUN_RAW_EXTRA_8080",
        canary_link.as_str(),
    ] {
        assert!(
            !all_outputs.contains(canary),
            "canary `{canary}` leaked into script results or session detail"
        );
        assert!(
            !captured_logs.contains(canary),
            "canary `{canary}` leaked into server logs: {captured_logs}"
        );
    }

    upload_server.abort();
    harness.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn file_read_failure_modes_in_run_return_done_with_note_and_write_no_file()
-> anyhow::Result<()> {
    let logs = captured_server_logs();
    let waits = ConnectorWaits {
        account_list_ttl: Duration::ZERO,
        ..ConnectorWaits::default()
    };
    let (harness, synthetic, billing, session) = start_connector_harness(false, waits).await?;
    enable_hosted_connectors(&harness, &billing).await;
    seed_account(
        &harness,
        &synthetic,
        "gmail",
        "personal",
        "reader@example.test",
        Access::Read,
    )
    .await?;

    let canary_shape = "CANARY_RUN_FAIL_SHAPE_8081";
    let canary_foreign = "CANARY_RUN_FAIL_FOREIGN_8081";
    let canary_redir_from = "CANARY_RUN_FAIL_REDIR_FROM_8081";
    let canary_redir_to = "CANARY_RUN_FAIL_REDIR_TO_8081";
    let canary_oversize = "CANARY_RUN_FAIL_OVERSIZE_8081";

    let redir_from = format!("https://{DEFAULT_FILE_HOST}/redir/{canary_redir_from}");
    let redir_to = format!("https://evil.example.test/{canary_redir_to}");
    synthetic.register_file_redirect(&url::Url::parse(&redir_from)?, url::Url::parse(&redir_to)?);

    let oversize_url = format!("https://{DEFAULT_FILE_HOST}/huge/{canary_oversize}");
    synthetic.register_file(
        &url::Url::parse(&oversize_url)?,
        vec![b'q'; usize::try_from(MAX_FILE_BYTES)? + 1],
    );

    let cases = vec![
        (
            "wrong_shape",
            json!({ "file": { "bad_key": format!("https://{DEFAULT_FILE_HOST}/{canary_shape}") } }),
        ),
        (
            "foreign_host",
            json!({
                "file": {
                    "name": "evil.pdf",
                    "mimetype": "application/pdf",
                    "s3url": format!("https://evil.example.test/{canary_foreign}")
                }
            }),
        ),
        (
            "off_list_redirect",
            json!({
                "file": {
                    "name": "redir.pdf",
                    "mimetype": "application/pdf",
                    "s3url": redir_from
                }
            }),
        ),
        (
            "over_25mb",
            json!({
                "file": {
                    "name": "huge.bin",
                    "mimetype": "application/octet-stream",
                    "s3url": oversize_url
                }
            }),
        ),
    ];

    let mut run_outputs = String::new();
    for (case, reply) in cases {
        synthetic.push_action_outcome("GMAIL_GET_ATTACHMENT", SyntheticOutcome::Succeed(reply));
        let res = harness
            .run(
                &session,
                r#"
                return await neo.callConnector({
                  action: 'GMAIL_GET_ATTACHMENT',
                  account: 'personal',
                  input: { message_id: 'msg_f', attachment_id: 'att_f', file_name: 'fail.pdf' }
                });
                "#,
            )
            .await?;
        run_outputs.push_str(&res.to_string());
        let val = returned_value(&res);
        assert_eq!(val["status"], "done", "{case}: {val}");
        assert!(val.get("data").is_none(), "{case} must have no data: {val}");
        let note = val["note"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("{case} must carry a string note: {val}"))?;
        assert!(!note.trim().is_empty(), "{case}: empty note");
        assert_eq!(run_effects(&res), "none", "{case}: {res}");
    }

    let downloads_dir = harness.downloads_dir();
    assert!(
        !downloads_dir.exists() || std::fs::read_dir(&downloads_dir)?.next().is_none(),
        "failure cases must write zero files to downloads dir"
    );

    let detail = fetch_session_detail(&harness, &session).await?;
    let all_text = format!("{run_outputs}{detail}");
    let captured_logs = logs.text();
    for canary in [
        canary_shape,
        canary_foreign,
        canary_redir_from,
        canary_redir_to,
        canary_oversize,
        "evil.example.test",
    ] {
        assert!(
            !all_text.contains(canary),
            "canary `{canary}` leaked into run results or session detail"
        );
        assert!(
            !captured_logs.contains(canary),
            "canary `{canary}` leaked into server logs: {captured_logs}"
        );
    }

    harness.shutdown().await;
    Ok(())
}
