//! Projects SDK operations into redacted cockpit rows under the host run dispatch.
//! Rows contain metadata only. The SDK owns execution and remains the
//! source of step timing and outcomes, including failed and cancelled operations.
//! The same bounded read supplies advisory labels for sent writes to foreign tabs.

use super::super::super::StartedSession;
use crate::api::mcp::page_naming::page_for_tab;
use crate::{
    AppState,
    db::audit_log::{DispatchPageFact, RecordToolDispatchInput},
    ids::DispatchId,
    services::{
        audit::AuditEvent,
        neo::{OperationName, OperationOutcome, RunOperation, RunOutcome},
        screenshots::{PendingJpeg, StepPicture},
        skill_draft::redact::sanitize_page,
    },
};
use browseros_core::TabId;
use browseros_mcp::token_estimate::TOKEN_ESTIMATOR_VERSION;
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};
use tokio::sync::oneshot;

struct PendingStep {
    event: AuditEvent,
    jpeg: Option<PendingJpeg>,
}

const ENRICHMENT_TIMEOUT: Duration = Duration::from_secs(3);
const PUBLICATION_TIMEOUT: Duration = Duration::from_secs(3);

/// The caller adds the notes to the reply and submits the parent before
/// publishing these child rows. Slow tab lookups must leave time for publication.
pub(in crate::api::mcp::service::playwright) struct PendingSteps {
    pub notes: Vec<String>,
    events: Vec<PendingStep>,
}

impl PendingSteps {
    /// The flush acknowledges the parent's database write, including failures.
    /// FIFO admission alone would allow orphan children after a failed parent insert.
    pub(in crate::api::mcp::service::playwright) async fn record(
        self,
        state: &AppState,
        session_id: &str,
    ) {
        let began = std::time::Instant::now();
        let publish = async {
            state.audit_worker.flush_session(session_id).await?;
            if self.events.is_empty() {
                return Ok(());
            }
            let mut pictures = Vec::new();
            for PendingStep { event, jpeg } in self.events {
                let receipt = jpeg.map(|jpeg| {
                    let (send, row) = oneshot::channel();
                    pictures.push(StepPicture { row, jpeg });
                    send
                });
                state
                    .audit_worker
                    .submit_with_receipt(event, receipt)
                    .await?;
            }
            // Publish the step rows before a picture can refresh their task summary.
            state.audit_worker.flush_session(session_id).await?;
            state
                .screenshots
                .attach_steps(session_id.to_owned(), pictures);
            Ok::<_, crate::error::AppError>(())
        };
        match tokio::time::timeout(PUBLICATION_TIMEOUT, publish).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => tracing::warn!(%error, "SDK child audit publication skipped"),
            Err(_) => tracing::warn!("SDK child audit publication timed out"),
        }
        tracing::debug!(
            elapsed_us = u64::try_from(began.elapsed().as_micros()).unwrap_or(u64::MAX),
            "SDK run steps publication completed"
        );
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::api::mcp::service::playwright) enum PageFactRetention {
    Retain,
    Withhold,
}

pub(in crate::api::mcp::service::playwright) async fn prepare(
    state: &AppState,
    started: &StartedSession,
    outcome: Option<&RunOutcome>,
    operations: &[RunOperation],
    parent: &DispatchId,
    page_facts: PageFactRetention,
) -> PendingSteps {
    let began = std::time::Instant::now();
    let cancel = started.session.child_token();
    // A stopped run can no longer refresh the browser. Preserve its audit rows even
    // when cancellation or a slow link cuts the optional page metadata short.
    let enrichment = async {
        let notes = foreign_write_notice(state, started, operations)
            .await
            .into_iter()
            .collect();
        let mut pages = BTreeMap::new();
        if !operations.is_empty()
            && let Some(browser) = state.browser.session().await
        {
            let _ = browser.pages.list().await;
            for tab in operations
                .iter()
                .filter_map(|op| op.tab_id)
                .collect::<BTreeSet<_>>()
            {
                if let Some(page) = browser.pages.get_info_by_tab(TabId(tab)).await {
                    pages.insert(tab, (page.page_id, site_host(&page.url)));
                }
            }
        }
        let owned = state
            .sessions
            .ownership()
            .owned_pages(started.session.convo_id())
            .await;
        (notes, pages, owned)
    };
    let (notes, pages, owned) = tokio::select! {
        biased;
        () = cancel.cancelled() => Default::default(),
        result = tokio::time::timeout(ENRICHMENT_TIMEOUT, enrichment) => result.unwrap_or_default(),
    };
    let events = projected_operations(operations)
        .map(|operation| {
            // Keep public `tool_dispatches` (served on CORS-* `GET /api/v1/sessions/{id}`)
            // on the historical live-tab lookup; intermediate and closed-tab metadata stays
            // exclusively in the private `local_dispatch_page_facts` sidecar for skill drafts.
            let page = operation.tab_id.and_then(|tab| pages.get(&tab));
            let page_id = page.map(|(id, _)| i64::from(id.0));
            let site_host = page.and_then(|(_, site)| site.as_deref());
            let allow_page_facts = page_facts == PageFactRetention::Retain
                && !matches!(operation.name, OperationName::Host { .. });
            // Derive sidecar page facts solely from the operation's own in-memory page state,
            // never from post-run live tab lookups.
            let page_fact = allow_page_facts
                .then(|| {
                    operation
                        .page_url()
                        .and_then(|url| sanitize_page(url, operation.page_title()))
                })
                .flatten()
                .map(|sanitized| DispatchPageFact {
                    host: sanitized.host,
                    path: sanitized.path,
                    title: sanitized.title,
                    search_term: sanitized.search_term,
                });
            let mut event = AuditEvent::without_preview(RecordToolDispatchInput {
                agent_id: started.session.convo_id().as_str().to_owned(),
                slug: started.session.agent().slug().to_owned(),
                agent_label: started.agent_label.clone(),
                session_id: started.session.id().as_str().to_owned(),
                tool_name: operation.name.audit_name().to_owned(),
                page_id,
                tab_id: operation.tab_id,
                target_id: None,
                url: None,
                title: None,
                // The cockpit reads positional arguments as a script call.
                // Preserve that shape without storing the script's values.
                args_json: json!(["[redacted]"]).to_string(),
                result_meta: operation.host_meta.clone().unwrap_or_else(|| {
                    let mut meta = json!({
                        "isError": matches!(operation.outcome, Some(OperationOutcome::Error)),
                        "cancelled": matches!(operation.outcome, Some(OperationOutcome::Cancelled)),
                        "siteHost": site_host,
                    });
                    if let Some(tokens) = operation.page_tokens {
                        meta["pageTokens"] = json!(tokens);
                    }
                    meta.to_string()
                }),
                duration_ms: operation.duration_ms.unwrap_or(0).max(0),
                created_at: Some(operation.started_at),
                dispatch_id: DispatchId::new(),
                parent_dispatch_id: Some(parent.clone()),
                // Child rows describe internal work, not extra MCP traffic.
                tool_input_token_estimate: 0,
                tool_output_token_estimate: 0,
                token_estimator_version: TOKEN_ESTIMATOR_VERSION,
            });
            event.page_fact = page_fact;
            let jpeg = outcome
                .filter(|_| page.is_some_and(|(id, _)| owned.contains(id)))
                .and_then(|run| run.take_screenshot(&operation.id));
            PendingStep { event, jpeg }
        })
        .collect();
    tracing::debug!(
        elapsed_us = u64::try_from(began.elapsed().as_micros()).unwrap_or(u64::MAX),
        "SDK run steps projection completed"
    );
    PendingSteps { notes, events }
}

fn site_host(raw: &str) -> Option<String> {
    let url = url::Url::parse(raw).ok()?;
    matches!(url.scheme(), "http" | "https")
        .then(|| url.host_str().map(str::to_owned))
        .flatten()
}

/// `task.newPage` records its `context.newPage` child too. Both map to the same
/// cockpit step, so retain the parent opening without hiding unrelated child work.
fn projected_operations(operations: &[RunOperation]) -> impl Iterator<Item = &RunOperation> {
    let page_openings = operations
        .iter()
        .filter(|operation| operation.name.audit_name() == "pages.newPage")
        .map(|operation| operation.id.as_str())
        .collect::<BTreeSet<_>>();
    operations.iter().filter(move |operation| {
        operation.name.audit_name() != "pages.newPage"
            || !operation
                .parent_id
                .as_deref()
                .is_some_and(|parent| page_openings.contains(parent))
    })
}

/// Reuse the legacy script notice's wording, with native tab ids that Playwright
/// callers can resolve. Deduplication keeps repeated writes to a tab to one label.
async fn foreign_write_notice(
    state: &AppState,
    started: &StartedSession,
    operations: &[RunOperation],
) -> Option<String> {
    let mut foreign = BTreeMap::new();
    let mut refreshed = false;
    for operation in operations
        .iter()
        .filter(|operation| operation.is_sent_write())
    {
        let Some(tab) = operation.tab_id else {
            continue;
        };
        if foreign.contains_key(&tab) {
            continue;
        }
        let mut page = page_for_tab(state, tab).await;
        // SDK and host receive native events independently. Reconcile once for
        // a missing foreign tab too, rather than relying on own-tab claim refresh.
        if page.is_none() && !refreshed {
            refreshed = true;
            if let Some(browser) = state.browser.session().await {
                let _ = browser.pages.list().await;
                page = page_for_tab(state, tab).await;
            }
        }
        // This is a post-run projection. A tab already closed has no live host
        // PageId, so its ownership cannot be inferred from a recycled native id.
        let Some(page) = page else {
            continue;
        };
        let owner = state.sessions.owner_of_page(&page).await;
        if owner.as_ref() != Some(started.session.convo_id()) {
            foreign.insert(tab, owner);
        }
    }
    if foreign.is_empty() {
        return None;
    }
    let sessions = state.sessions.snapshot().await;
    let listed = foreign
        .into_iter()
        .map(|(tab, owner)| {
            let owner = owner.map_or_else(
                || "the user".to_owned(),
                |owner| {
                    let session = sessions.iter().find(|session| session.convo_id() == &owner);
                    let label = session.map_or_else(
                        || owner.as_str().to_owned(),
                        |session| session.agent().label().to_owned(),
                    );
                    // A reconnect changes the conversation id. Preserve the old
                    // notice's attribution to the caller's own earlier work.
                    let same_client = session.map_or_else(
                        || {
                            crate::identity::convo_id_belongs_to_slug(
                                &owner,
                                started.session.agent().slug(),
                            )
                        },
                        |session| session.agent().slug() == started.session.agent().slug(),
                    );
                    if same_client {
                        format!("your earlier session ({label})")
                    } else {
                        format!("another agent ({label})")
                    }
                },
            );
            format!("tab {tab} belongs to {owner}")
        })
        .collect::<Vec<_>>()
        .join("; ");
    Some(format!(
        "Note: this script used tabs that are not yours. {listed}. You are allowed to use them; leave them as you found them unless the user asked you to change them."
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn live_flow_reads_save_only_their_token_estimates() -> anyhow::Result<()> {
        use super::super::super::host::{FlowRun, RunHost};
        use crate::{
            api::mcp::{service::ClawMcpService, test_support::desktop_playwright_call},
            services::flow::compose::Mode,
        };
        use neo_server::hosted::HostHandler;
        use neo_trace::{OperationId, RunId};

        let call = desktop_playwright_call("run", json!({})).await?;
        let service = ClawMcpService::new(call.state);
        let started = service.ensure_session_started(call.session_id).await?;
        let host = |mode| {
            RunHost::new(
                service.page_actions(),
                &started,
                started.session.child_token(),
                Some(FlowRun::new(mode, Default::default())),
                crate::clock::now_epoch_ms(),
            )
        };
        for mode in [Mode::Verify, Mode::Triage, Mode::Parse] {
            assert!(
                !host(mode).measures_read("page.title"),
                "no savings for {mode:?}"
            );
        }
        let live = host(Mode::Live);
        assert!(live.measures_read("page.title"));
        assert!(live.measures_read("locator.count"));
        assert!(!live.measures_read("locator.fill"));
        assert!(!live.measures_read("page.screenshot"));
        let run = RunId::new();
        let title = OperationId::new(run, 1);
        let count = OperationId::new(run, 2);
        let mut operations = vec![
            operation(&title.to_string(), None, "page.title")?,
            operation(&count.to_string(), None, "locator.count")?,
        ];
        // Concurrent reads can finish in reverse order. Only their sizes cross the bridge.
        live.read_completed(count, 1);
        live.read_completed(title, 13);
        live.collect(&mut operations);
        let state = &service.state;
        let parent = call.dispatch_id;
        prepare(
            state,
            &started,
            None,
            &operations,
            &parent,
            PageFactRetention::Withhold,
        )
        .await
        .record(state, started.session.id().as_str())
        .await;
        let rows = state
            .audit_log
            .dispatches_with_parent(parent.as_str())
            .await?;
        assert_eq!(rows.len(), 2, "each SDK read gets one audit row");
        for (row, tokens) in rows.iter().zip([5, 1]) {
            assert_eq!(row.tool_name, "read");
            assert_eq!(
                row.tool_input_token_estimate, 0,
                "internal read has no MCP request"
            );
            assert_eq!(
                row.tool_output_token_estimate, 0,
                "internal read has no MCP reply"
            );
            assert_eq!(row.args_json.as_deref(), Some(r#"["[redacted]"]"#));
            let meta: serde_json::Value =
                serde_json::from_str(row.result_meta.as_deref().unwrap_or_default())?;
            assert_eq!(
                meta,
                json!({"isError":false, "cancelled":false, "siteHost":null, "pageTokens":tokens}),
                "the audit must retain only the estimate and existing metadata"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn replay_publishes_before_capture_and_checks_session_ownership() -> anyhow::Result<()> {
        use crate::{
            api::mcp::test_support::desktop_playwright_call, services::audit::tests::event,
        };
        use tokio::time::timeout;

        let state = desktop_playwright_call("run", json!({})).await?.state;
        let parent = DispatchId::new();
        let child = |name| {
            let mut row = event("s1", name);
            row.input.parent_dispatch_id = Some(parent.clone());
            row
        };
        let (camera, jpeg) = oneshot::channel();
        let steps = PendingSteps {
            events: vec![
                PendingStep {
                    event: child("await_human_help"),
                    jpeg: None,
                },
                PendingStep {
                    event: child("input.click"),
                    jpeg: Some(Box::pin(async move { jpeg.await.ok() })),
                },
            ],
            notes: Vec::new(),
        };

        timeout(Duration::from_secs(3), steps.record(&state, "s1")).await?;
        let rows = state
            .audit_log
            .dispatches_with_parent(parent.as_str())
            .await?;
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|row| !row.has_screenshot));
        assert_eq!(rows[0].tool_name, "await_human_help");
        assert_eq!(rows[1].tool_name, "input.click");
        let id = rows[1].id;
        let bytes = vec![255, 216, 255];
        assert!(camera.send(bytes.clone()).is_ok());
        timeout(Duration::from_secs(3), async {
            while !state.audit_log.session_owns_screenshot("s1", id).await? {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            anyhow::Ok(())
        })
        .await??;
        assert!(
            !state
                .audit_log
                .session_owns_screenshot("s1", rows[0].id)
                .await?
        );
        assert_eq!(state.screenshots.read("s1", id).await?, bytes);
        assert!(state.screenshots.read("other", id).await.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn stalled_tab_listing_still_publishes_all_host_children() -> anyhow::Result<()> {
        use crate::{
            api::mcp::{
                observers::audit::{LocalToolDispatch, record_local_tool_dispatch},
                test_support::{ProfileConnection, current_session, desktop_playwright_call},
            },
            db::audit_log::ListDispatchesQuery,
        };
        use std::{sync::atomic::Ordering, time::Duration};

        let call = desktop_playwright_call("run", json!({})).await?;
        let state = call.state;
        let identity = call
            .identity
            .ok_or_else(|| anyhow::anyhow!("missing session"))?;
        let started = StartedSession {
            session: identity.session,
            agent_label: identity.agent_label,
        };
        let connection = ProfileConnection::new();
        connection.stall_tab_listing.store(true, Ordering::SeqCst);
        state
            .browser
            .set_session_for_testing(current_session(connection))
            .await;

        let methods = [
            ("neo.requestHelp", "request_human_help"),
            ("neo.awaitHelp", "await_human_help"),
            ("neo.pursue", "pursue"),
            ("neo.saveSkill", "save_skill"),
            ("neo.markSkillRun", "mark_skill_run"),
            ("neo.openWindow", "windows"),
        ];
        let mut operations = Vec::new();
        for (name, _) in methods {
            let method = crate::services::neo::methods::by_name(name)
                .ok_or_else(|| anyhow::anyhow!("unregistered method {name}"))?;
            let tab = matches!(name, "neo.requestHelp" | "neo.pursue").then_some(TabId(101));
            let mut op = RunOperation::host(name.into(), method, tab);
            op.finish_host(Some(
                &json!({"requestId":"private-id", "note":"private-note"}),
            ));
            operations.push(op);
        }
        let parent = call.dispatch_id;
        tokio::time::pause();
        let before = tokio::time::Instant::now();
        let pending = tokio::time::timeout(
            Duration::from_secs(4),
            prepare(
                &state,
                &started,
                None,
                &operations,
                &parent,
                PageFactRetention::Retain,
            ),
        )
        .await?;
        assert!(before.elapsed() >= Duration::from_secs(3));
        tokio::time::resume();

        record_local_tool_dispatch(
            &state,
            LocalToolDispatch {
                session: &started.session,
                agent_label: &started.agent_label,
                tool_name: "run",
                raw_args: &json!({}),
                result: &browseros_mcp::ToolResult::text("done", None),
                duration_ms: 0,
                dispatch_id: parent.clone(),
            },
        )
        .await?;
        let session_id = started.session.id().as_str();
        pending.record(&state, session_id).await;
        // Read every admitted row even if publication returned before its flush.
        state.audit_worker.flush_session(session_id).await?;
        let mut rows = state
            .audit_log
            .list_dispatches(ListDispatchesQuery {
                session_id: Some(session_id.to_owned()),
                ..Default::default()
            })
            .await?
            .rows;
        let run = rows
            .pop()
            .ok_or_else(|| anyhow::anyhow!("missing parent"))?;
        assert_eq!(run.dispatch_id.as_deref(), Some(parent.as_str()));
        assert_eq!(
            rows.len(),
            methods.len(),
            "all host calls must survive a browser timeout"
        );
        for (row, (_, tool)) in rows.iter().rev().zip(methods) {
            assert_eq!(row.tool_name, tool);
            assert_eq!(row.parent_dispatch_id.as_deref(), Some(parent.as_str()));
            assert_eq!(row.args_json.as_deref(), Some(r#"["[redacted]"]"#));
            if tool == "windows" {
                let meta: serde_json::Value =
                    serde_json::from_str(row.result_meta.as_deref().unwrap_or_default())?;
                assert_eq!(meta["browserMethod"], "neo.openWindow");
            }
            assert!(
                !row.result_meta
                    .as_deref()
                    .unwrap_or_default()
                    .contains("private-")
            );
            assert!(row.url.is_none() && row.title.is_none());
        }
        Ok(())
    }

    fn operation(
        id: &str,
        parent_id: Option<&str>,
        name: &str,
    ) -> serde_json::Result<RunOperation> {
        serde_json::from_value(json!({
            "id": id,
            "parentId": parent_id,
            "name": name,
            "tabId": null,
            "startedAt": 1_000,
            "durationMs": 20,
            "outcome": "ok",
            "effect": "write",
            "delivery": "done",
        }))
    }

    #[test]
    fn a_skill_site_keeps_only_the_web_host() {
        assert_eq!(
            site_host("https://person:secret@shop.example.com/account/private?q=secret#token"),
            Some("shop.example.com".to_string())
        );
        for url in ["about:blank", "file:///private/doc.txt", "not a URL"] {
            assert_eq!(site_host(url), None);
        }
    }

    #[test]
    fn replay_uses_registered_sdk_wire_names_and_redacts_unknown_calls() -> anyhow::Result<()> {
        for (wire, tool) in [
            ("page.ariaSnapshot", "read"),
            ("locator.ariaSnapshot", "read"),
            ("mouse.click", "input.click"),
            ("mouse.wheel", "input.scroll"),
            ("keyboard.press", "input.press"),
            ("keyboard.type", "input.fill"),
            ("keyboard.insertText", "input.fill"),
            ("locator.check", "input.check"),
            ("locator.uncheck", "input.uncheck"),
            ("locator.dragTo", "input.drag"),
            ("locator.setInputFiles", "upload"),
            ("page.pdf", "pdf"),
            ("dialog.accept", "dialog.accept"),
            ("dialog.dismiss", "dialog.dismiss"),
            ("private-script-method", "sdk.operation"),
        ] {
            let op = operation("op", None, wire)?;
            assert_eq!(op.name.audit_name(), tool, "{wire}");
            assert!(!op.permits_journal(), "do not admit new writes: {wire}");
        }
        Ok(())
    }

    #[test]
    fn task_page_open_projects_once_from_parent_child_operations() -> anyhow::Result<()> {
        let operations = vec![
            operation("run:1", None, "task.newPage")?,
            operation("run:2", Some("run:1"), "context.newPage")?,
        ];
        let projected = projected_operations(&operations).collect::<Vec<_>>();
        assert_eq!(projected.len(), 1);
        assert_eq!(projected[0].id, "run:1");
        assert_eq!(projected[0].name.audit_name(), "pages.newPage");
        Ok(())
    }

    #[test]
    fn distinct_page_openings_survive_identical_timing() -> anyhow::Result<()> {
        let operations = vec![
            operation("run:1", None, "context.newPage")?,
            operation("run:2", None, "task.newPage")?,
            operation("run:3", Some("run:2"), "context.newPage")?,
            operation("run:4", None, "task.newPage")?,
            operation("run:5", Some("run:4"), "context.newPage")?,
        ];
        let ids = projected_operations(&operations)
            .map(|operation| operation.id.as_str())
            .collect::<Vec<_>>();
        assert_eq!(ids, ["run:1", "run:2", "run:4"]);
        Ok(())
    }

    #[test]
    fn unrelated_nested_operations_remain_visible() -> anyhow::Result<()> {
        let operations = vec![
            operation("run:1", None, "task.newPage")?,
            operation("run:2", Some("run:1"), "context.newPage")?,
            operation("run:3", Some("run:1"), "page.goto")?,
            operation("run:4", Some("run:1"), "page.title")?,
            operation("run:5", Some("run:4"), "locator.count")?,
            operation("run:6", Some("run:4"), "context.newPage")?,
            operation("run:7", Some("run:missing"), "context.newPage")?,
        ];
        let ids = projected_operations(&operations)
            .map(|operation| operation.id.as_str())
            .collect::<Vec<_>>();
        assert_eq!(ids, ["run:1", "run:3", "run:4", "run:5", "run:6", "run:7"]);
        Ok(())
    }

    fn operation_with_page(
        id: &str,
        parent_id: Option<&str>,
        name: &str,
        tab_id: Option<i64>,
        started_at: i64,
        page: serde_json::Value,
    ) -> serde_json::Result<RunOperation> {
        serde_json::from_value(json!({
            "id": id,
            "parentId": parent_id,
            "name": name,
            "tabId": tab_id,
            "page": page,
            "startedAt": started_at,
            "durationMs": 20,
            "outcome": "ok",
            "effect": "write",
            "delivery": "done",
        }))
    }

    #[tokio::test]
    async fn playwright_catalog_projection_persists_scrubbed_page_facts_and_feeds_digest()
    -> anyhow::Result<()> {
        use crate::{
            api::mcp::{service::ClawMcpService, test_support::desktop_playwright_call},
            db::audit_log::SDK_RUN_ID_KEY,
            services::skill_draft::digest,
        };

        let call = desktop_playwright_call("run", json!({})).await?;
        let service = ClawMcpService::new(call.state);
        let started = service.ensure_session_started(call.session_id).await?;
        let state = &service.state;
        let session_id = started.session.id().as_str();
        let parent = call.dispatch_id;
        let base = crate::clock::now_epoch_ms();

        state
            .audit_worker
            .submit(AuditEvent::without_preview(RecordToolDispatchInput {
                agent_id: started.session.convo_id().as_str().to_owned(),
                slug: started.session.agent().slug().to_owned(),
                agent_label: started.agent_label.clone(),
                session_id: session_id.to_owned(),
                tool_name: "run".to_owned(),
                page_id: None,
                tab_id: None,
                target_id: None,
                url: None,
                title: None,
                args_json: json!({ "code": "[redacted]" }).to_string(),
                result_meta: json!({
                    "isError": false,
                    "cancelled": false,
                    (SDK_RUN_ID_KEY): "sdk-catalog-1",
                    "contentSummary": "1 block(s)",
                })
                .to_string(),
                duration_ms: 100,
                created_at: Some(base),
                dispatch_id: parent.clone(),
                parent_dispatch_id: None,
                tool_input_token_estimate: 10,
                tool_output_token_estimate: 10,
                token_estimator_version: TOKEN_ESTIMATOR_VERSION,
            }))
            .await?;

        // Tab 77 is intentionally absent from `state.browser` to verify that closed-tab
        // `siteHost` and sidecar page facts survive via `operation.page_url()`.
        let operations = vec![
            operation_with_page(
                "run:1",
                None,
                "task.newPage",
                None,
                base + 10,
                json!({ "tabId": 77, "url": "about:blank", "title": "" }),
            )?,
            operation_with_page(
                "run:2",
                None,
                "page.goto",
                Some(77),
                base + 20,
                json!({
                    "tabId": 77,
                    "url": "http://user:secret@127.0.0.1:4173/catalog?session=tok_abc123456789xyz012#secret-frag",
                    "title": "Books Catalog | Order 4111 1111 1111 1111"
                }),
            )?,
            operation_with_page(
                "run:3",
                None,
                "locator.fill",
                Some(77),
                base + 30,
                json!({
                    "tabId": 77,
                    "url": "http://127.0.0.1:4173/catalog",
                    "title": "Books Catalog"
                }),
            )?,
            operation_with_page(
                "run:4",
                None,
                "locator.press",
                Some(77),
                base + 40,
                json!({
                    "tabId": 77,
                    "url": "http://127.0.0.1:4173/catalog/search?q=Navigation&email=jane%40example.com",
                    "title": "Search Results - jane@example.com"
                }),
            )?,
            operation_with_page(
                "run:5",
                None,
                "locator.click",
                Some(77),
                base + 50,
                json!({
                    "tabId": 77,
                    "url": "http://127.0.0.1:4173/catalog/books/987654?token=a1b2c3d4e5f6g7h8i9j0",
                    "title": "Book Detail"
                }),
            )?,
            operation_with_page(
                "run:6",
                None,
                "page.title",
                Some(77),
                base + 60,
                json!({
                    "tabId": 77,
                    "url": "http://127.0.0.1:4173/catalog/books/987654",
                    "title": "Book Detail"
                }),
            )?,
        ];

        prepare(
            state,
            &started,
            None,
            &operations,
            &parent,
            PageFactRetention::Retain,
        )
        .await
        .record(state, session_id)
        .await;
        state.audit_worker.flush_session(session_id).await?;
        state
            .audit_log
            .record_session_end(session_id, "closed", None)
            .await?;

        let children = state
            .audit_log
            .dispatches_with_parent(parent.as_str())
            .await?;
        assert_eq!(children.len(), 6);
        for (idx, row) in children.iter().enumerate() {
            assert!(row.url.is_none(), "child {idx} leaked url");
            assert!(row.title.is_none(), "child {idx} leaked title");
            assert_eq!(row.args_json.as_deref(), Some(r#"["[redacted]"]"#));
            let meta: serde_json::Value =
                serde_json::from_str(row.result_meta.as_deref().unwrap_or_default())?;
            assert!(
                meta["siteHost"].is_null(),
                "public tool_dispatches keeps historical live-tab siteHost lookup; closed tabs stay private"
            );
        }

        let page_facts = state
            .audit_log
            .local_dispatch_page_facts(session_id)
            .await?;
        assert_eq!(page_facts.len(), 5, "about:blank newPage gets no page fact");
        assert!(!page_facts.contains_key(&children[0].id));
        let facts_debug = format!("{page_facts:?}");
        for leaked in [
            "secret",
            "tok_abc",
            "4111",
            "jane",
            "987654",
            "a1b2c3",
            "secret-frag",
            "user",
        ] {
            assert!(
                !facts_debug.contains(leaked),
                "{leaked} leaked into page_facts: {facts_debug}"
            );
        }

        let task = state
            .audit_log
            .get_task(session_id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("missing task"))?;
        let draft = digest::build_with_page_facts(&task, &page_facts)
            .ok_or_else(|| anyhow::anyhow!("missing draft"))?;
        assert_eq!(draft.site, "127.0.0.1");
        assert_eq!(
            draft.steps,
            vec![
                "Opened Books Catalog | Order [removed]",
                "Typed into Books Catalog",
                "Pressed a key on Search Results - [removed]",
                "Clicked on Book Detail",
                "Read Book Detail",
            ]
        );
        let paths: Vec<&str> = draft.pages.iter().map(|page| page.path.as_str()).collect();
        assert_eq!(
            paths,
            vec!["/catalog", "/catalog/search", "/catalog/books/{id}"]
        );
        assert_eq!(
            draft
                .fields
                .first()
                .and_then(|field| field.value.as_deref()),
            Some("Navigation")
        );
        Ok(())
    }

    #[tokio::test]
    async fn withhold_and_host_operations_persist_no_page_facts() -> anyhow::Result<()> {
        use crate::api::mcp::{service::ClawMcpService, test_support::desktop_playwright_call};

        let call = desktop_playwright_call("run", json!({})).await?;
        let service = ClawMcpService::new(call.state);
        let started = service.ensure_session_started(call.session_id).await?;
        let state = &service.state;
        let session_id = started.session.id().as_str();
        let parent = call.dispatch_id;

        let withheld_op = operation_with_page(
            "run:1",
            None,
            "page.goto",
            Some(42),
            1_000,
            json!({
                "tabId": 42,
                "url": "https://shop.example.com/catalog?q=Navigation",
                "title": "Catalog"
            }),
        )?;
        prepare(
            state,
            &started,
            None,
            &[withheld_op],
            &parent,
            PageFactRetention::Withhold,
        )
        .await
        .record(state, session_id)
        .await;

        let mut pursue_op = operation_with_page(
            "run:2",
            None,
            "page.goto",
            Some(42),
            1_100,
            json!({
                "tabId": 42,
                "url": "https://shop.example.com/checkout?q=books",
                "title": "Checkout"
            }),
        )?;
        pursue_op.name = OperationName::Host {
            tool: "pursue".to_owned(),
            browser_method: None,
        };
        assert!(pursue_op.page_url().is_some());
        assert!(pursue_op.page_title().is_some());

        let mut browser_host_op = operation_with_page(
            "run:3",
            None,
            "page.goto",
            Some(42),
            1_200,
            json!({
                "tabId": 42,
                "url": "https://shop.example.com/orders/12345",
                "title": "Orders"
            }),
        )?;
        browser_host_op.name = OperationName::Host {
            tool: "windows".to_owned(),
            browser_method: Some("neo.openWindow".to_owned()),
        };

        prepare(
            state,
            &started,
            None,
            &[pursue_op, browser_host_op],
            &parent,
            PageFactRetention::Retain,
        )
        .await
        .record(state, session_id)
        .await;
        state.audit_worker.flush_session(session_id).await?;

        let rows = state
            .audit_log
            .dispatches_with_parent(parent.as_str())
            .await?;
        assert_eq!(rows.len(), 3);
        let first_meta: serde_json::Value =
            serde_json::from_str(rows[0].result_meta.as_deref().unwrap_or_default())?;
        assert!(
            first_meta["siteHost"].is_null(),
            "withheld op must not derive siteHost from operation page_url"
        );

        let facts = state
            .audit_log
            .local_dispatch_page_facts(session_id)
            .await?;
        assert!(
            facts.is_empty(),
            "withheld and Host ops must persist zero page facts, got {facts:?}"
        );
        Ok(())
    }

    #[test]
    fn every_non_other_operation_name_is_handled_by_skill_draft_digest() -> anyhow::Result<()> {
        use crate::{
            db::audit_log::{SDK_RUN_ID_KEY, TaskDetail, TaskStatus, TaskSummary, ToolDispatchRow},
            services::skill_draft::digest,
        };
        use std::collections::HashMap;

        let variants = [
            OperationName::Host {
                tool: "pursue".to_owned(),
                browser_method: None,
            },
            OperationName::Navigate,
            OperationName::NewPage,
            OperationName::Back,
            OperationName::Forward,
            OperationName::Reload,
            OperationName::Click,
            OperationName::MouseClick,
            OperationName::Scroll,
            OperationName::Drag,
            OperationName::Check,
            OperationName::Uncheck,
            OperationName::DialogAccept,
            OperationName::DialogDismiss,
            OperationName::Upload,
            OperationName::Pdf,
            OperationName::Download,
            OperationName::Captcha,
            OperationName::Fill,
            OperationName::Press,
            OperationName::Hover,
            OperationName::Select,
            OperationName::Read,
            OperationName::Screenshot,
            OperationName::Close,
        ];

        for variant in variants {
            let expects_step = match &variant {
                OperationName::Host { .. }
                | OperationName::Navigate
                | OperationName::NewPage
                | OperationName::Back
                | OperationName::Forward
                | OperationName::Reload
                | OperationName::Click
                | OperationName::MouseClick
                | OperationName::Scroll
                | OperationName::Drag
                | OperationName::Check
                | OperationName::Uncheck
                | OperationName::DialogAccept
                | OperationName::DialogDismiss
                | OperationName::Upload
                | OperationName::Pdf
                | OperationName::Download
                | OperationName::Captcha
                | OperationName::Fill
                | OperationName::Press
                | OperationName::Hover
                | OperationName::Select
                | OperationName::Read => true,
                OperationName::Screenshot | OperationName::Close => false,
                OperationName::Other => anyhow::bail!("non-Other variants only"),
            };

            let tool_name = variant.audit_name().to_owned();
            let parent = ToolDispatchRow {
                id: 1,
                created_at: 1_000,
                agent_id: "agent".into(),
                slug: "claude-code".into(),
                agent_label: "Claude Code".into(),
                session_id: "sess".into(),
                tool_name: "run".into(),
                page_id: None,
                tab_id: None,
                target_id: None,
                url: None,
                title: None,
                args_json: Some(json!({ "code": "[redacted]" }).to_string()),
                result_meta: Some(
                    json!({
                        "isError": false,
                        "cancelled": false,
                        (SDK_RUN_ID_KEY): "sdk-vocab",
                    })
                    .to_string(),
                ),
                duration_ms: Some(10),
                tool_input_token_estimate: 0,
                tool_output_token_estimate: 0,
                token_estimator_version: 1,
                dispatch_id: Some("run-vocab".into()),
                parent_dispatch_id: None,
                has_screenshot: false,
            };
            let child = ToolDispatchRow {
                id: 2,
                created_at: 1_010,
                tool_name: tool_name.clone(),
                args_json: Some(json!(["[redacted]"]).to_string()),
                result_meta: Some(
                    json!({
                        "isError": false,
                        "cancelled": false,
                        "siteHost": "shop.example.com",
                    })
                    .to_string(),
                ),
                dispatch_id: Some("child-vocab".into()),
                parent_dispatch_id: Some("run-vocab".into()),
                ..parent.clone()
            };
            let task = TaskDetail {
                summary: TaskSummary {
                    session_id: "sess".into(),
                    agent_id: "agent".into(),
                    slug: "claude-code".into(),
                    agent_label: "Claude Code".into(),
                    title: "Catalog task".into(),
                    site: Some("shop.example.com".into()),
                    started_at: 1_000,
                    ended_at: Some(2_000),
                    duration_ms: 1_000,
                    dispatch_count: 2,
                    tool_sequence: vec![],
                    status: TaskStatus::Done,
                    error_count: 0,
                    last_screenshot_dispatch_id: None,
                    cursor_id: 1,
                    has_screenshots: false,
                    tool_input_token_estimate: 0,
                    tool_output_token_estimate: 0,
                    tokens_measured: false,
                    task_summary: Some("Browse catalog".into()),
                },
                dispatches: vec![parent, child],
                screenshot_dispatch_ids: vec![],
                start_event: None,
                end_event: None,
            };
            let facts = HashMap::from([(
                2_i64,
                DispatchPageFact {
                    host: "shop.example.com".into(),
                    path: "/catalog".into(),
                    title: Some("Catalog".into()),
                    search_term: None,
                },
            )]);
            let draft = digest::build_with_page_facts(&task, &facts)
                .ok_or_else(|| anyhow::anyhow!("missing digest for {tool_name}"))?;
            if expects_step {
                assert!(
                    !draft.steps.is_empty()
                        && draft.steps != vec!["Ran a script on the page".to_string()],
                    "{tool_name} must yield a concrete digest step, got {:?}",
                    draft.steps
                );
            } else {
                assert_eq!(
                    draft.steps,
                    vec!["Ran a script on the page".to_string()],
                    "{tool_name} should be ignored as behind-the-scenes"
                );
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn sidecar_masks_grouped_ibans_and_address_titles_while_keeping_public_controls()
    -> anyhow::Result<()> {
        use crate::api::mcp::{service::ClawMcpService, test_support::desktop_playwright_call};
        use crate::services::skill_draft::digest;

        let call = desktop_playwright_call("run", json!({})).await?;
        let service = ClawMcpService::new(call.state);
        let started = service.ensure_session_started(call.session_id).await?;
        let state = &service.state;
        let session_id = started.session.id().as_str();
        let parent = call.dispatch_id;
        let base = 5_000_i64;

        let parent_event = AuditEvent::without_preview(RecordToolDispatchInput {
            agent_id: started.session.convo_id().as_str().to_owned(),
            slug: started.session.agent().slug().to_owned(),
            agent_label: started.agent_label.clone(),
            session_id: session_id.to_owned(),
            tool_name: "run".to_owned(),
            page_id: None,
            tab_id: None,
            target_id: None,
            url: None,
            title: None,
            args_json: json!({ "code": "[redacted]" }).to_string(),
            result_meta: json!({
                "isError": false,
                "cancelled": false,
                "sdkRunId": "sdk-redaction-regression",
                "contentSummary": "1 block(s)",
            })
            .to_string(),
            duration_ms: 40,
            created_at: Some(base),
            dispatch_id: parent.clone(),
            parent_dispatch_id: None,
            tool_input_token_estimate: 0,
            tool_output_token_estimate: 0,
            token_estimator_version: TOKEN_ESTIMATOR_VERSION,
        });
        state.audit_worker.submit(parent_event).await?;
        state.audit_worker.flush_session(session_id).await?;

        let iban = "MT84 MALT 0110 0001 2345 MTLC AST0 01S";
        let mixed_case_iban = "MT84 MALT 0110 0001 2345 mtlc ast0 01s";
        let alpha_iban = "LU46 001A BCDE FGHI JKLM";
        let missing_space_iban = "LU46001A BCDE FGHI JKLM";
        let merged_prefix_iban = "LU46001ABCDEFGHI JKLM";
        let malformed_de_iban = "DE89 3704 0044 0532 013X 00";
        let echoed_url = "https://catalog.test/search?q=Navigation&session=rosebud#private";
        let operations = vec![
            operation_with_page(
                "run:1",
                None,
                "page.goto",
                Some(88),
                base + 10,
                json!({
                    "tabId": 88,
                    "url": format!("https://catalog.test/account?q={iban}"),
                    "title": iban
                }),
            )?,
            operation_with_page(
                "run:2",
                None,
                "page.goto",
                Some(88),
                base + 20,
                json!({
                    "tabId": 88,
                    "url": echoed_url,
                    "title": echoed_url
                }),
            )?,
            operation_with_page(
                "run:3",
                None,
                "locator.click",
                Some(88),
                base + 30,
                json!({
                    "tabId": 88,
                    "url": "https://catalog.test/courses?q=CS10+Fall+2024",
                    "title": "CS10 Fall 2024"
                }),
            )?,
            operation_with_page(
                "run:4",
                None,
                "page.title",
                Some(88),
                base + 40,
                json!({
                    "tabId": 88,
                    "url": "https://catalog.test/viewer",
                    "title": "Viewing https://catalog.test/search?q=Navigation&session=rosebud#private"
                }),
            )?,
            operation_with_page(
                "run:5",
                None,
                "page.goto",
                Some(88),
                base + 50,
                json!({
                    "tabId": 88,
                    "url": format!("https://catalog.test/lu-account?q={alpha_iban}"),
                    "title": alpha_iban
                }),
            )?,
            operation_with_page(
                "run:6",
                None,
                "page.goto",
                Some(88),
                base + 60,
                json!({
                    "tabId": 88,
                    "url": format!("https://catalog.test/mixed-account?q={mixed_case_iban}"),
                    "title": mixed_case_iban
                }),
            )?,
            operation_with_page(
                "run:7",
                None,
                "page.goto",
                Some(88),
                base + 70,
                json!({
                    "tabId": 88,
                    "url": format!("https://catalog.test/missing-space?q={missing_space_iban}"),
                    "title": missing_space_iban
                }),
            )?,
            operation_with_page(
                "run:8",
                None,
                "page.goto",
                Some(88),
                base + 80,
                json!({
                    "tabId": 88,
                    "url": format!("https://catalog.test/merged-prefix?q={merged_prefix_iban}"),
                    "title": merged_prefix_iban
                }),
            )?,
            operation_with_page(
                "run:9",
                None,
                "page.goto",
                Some(88),
                base + 90,
                json!({
                    "tabId": 88,
                    "url": format!("https://catalog.test/malformed-de?q={malformed_de_iban}"),
                    "title": malformed_de_iban
                }),
            )?,
        ];

        prepare(
            state,
            &started,
            None,
            &operations,
            &parent,
            PageFactRetention::Retain,
        )
        .await
        .record(state, session_id)
        .await;
        state.audit_worker.flush_session(session_id).await?;
        state
            .audit_log
            .record_session_end(session_id, "closed", None)
            .await?;

        let children = state
            .audit_log
            .dispatches_with_parent(parent.as_str())
            .await?;
        assert_eq!(children.len(), 9);
        let facts = state
            .audit_log
            .local_dispatch_page_facts(session_id)
            .await?;
        assert_eq!(facts.len(), 9);

        let account_fact = &facts[&children[0].id];
        assert_eq!(account_fact.host, "catalog.test");
        assert_eq!(account_fact.path, "/account");
        assert_eq!(account_fact.title, None);
        assert_eq!(account_fact.search_term, None);

        let echo_fact = &facts[&children[1].id];
        assert_eq!(echo_fact.host, "catalog.test");
        assert_eq!(echo_fact.path, "/search");
        assert_eq!(echo_fact.title, None);
        assert_eq!(echo_fact.search_term.as_deref(), Some("Navigation"));

        let control_fact = &facts[&children[2].id];
        assert_eq!(control_fact.title.as_deref(), Some("CS10 Fall 2024"));
        assert_eq!(control_fact.search_term.as_deref(), Some("CS10 Fall 2024"));

        let embedded_fact = &facts[&children[3].id];
        assert_eq!(embedded_fact.title.as_deref(), Some("Viewing [removed]"));

        for (idx, expected_path) in [
            (4, "/lu-account"),
            (5, "/mixed-account"),
            (6, "/missing-space"),
            (7, "/merged-prefix"),
            (8, "/malformed-de"),
        ] {
            let fact = &facts[&children[idx].id];
            assert_eq!(fact.path, expected_path);
            assert_eq!(fact.title, None, "row {idx} leaked title");
            assert_eq!(fact.search_term, None, "row {idx} leaked search_term");
        }

        let facts_debug = format!("{facts:?}");
        for leaked in [
            "DE89", "3704", "013X", "LU46", "001A", "BCDE", "FGHI", "JKLM", "MT84", "MALT", "MTLC",
            "mtlc", "AST0", "ast0", "01S", "01s", "rosebud", "private", "session=",
        ] {
            assert!(
                !facts_debug.contains(leaked),
                "{leaked} leaked into sidecar: {facts_debug}"
            );
        }

        let task = state
            .audit_log
            .get_task(session_id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("missing task"))?;
        let draft = digest::build_with_page_facts(&task, &facts)
            .ok_or_else(|| anyhow::anyhow!("missing draft"))?;
        let draft_json = serde_json::to_string(&draft)?;
        assert_eq!(draft.site, "catalog.test");
        assert_eq!(
            draft.steps,
            vec![
                "Opened catalog.test",
                "Clicked on CS10 Fall 2024",
                "Read Viewing [removed]",
                "Opened catalog.test",
            ]
        );
        for leaked in [
            "DE89", "3704", "013X", "LU46", "001A", "BCDE", "FGHI", "JKLM", "MT84", "MALT", "MTLC",
            "mtlc", "AST0", "ast0", "01S", "01s", "rosebud", "private", "session=",
        ] {
            assert!(
                !draft_json.contains(leaked),
                "{leaked} leaked into draft: {draft_json}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn retain_mode_strips_embedded_url_search_terms_before_sidecar_storage()
    -> anyhow::Result<()> {
        use crate::api::mcp::{service::ClawMcpService, test_support::desktop_playwright_call};
        use crate::services::skill_draft::digest;

        let call = desktop_playwright_call("run", json!({})).await?;
        let service = ClawMcpService::new(call.state);
        let started = service.ensure_session_started(call.session_id).await?;
        let state = &service.state;
        let session_id = started.session.id().as_str();
        let parent = call.dispatch_id;
        let base = 6_000_i64;

        let parent_event = AuditEvent::without_preview(RecordToolDispatchInput {
            agent_id: started.session.convo_id().as_str().to_owned(),
            slug: started.session.agent().slug().to_owned(),
            agent_label: started.agent_label.clone(),
            session_id: session_id.to_owned(),
            tool_name: "run".to_owned(),
            page_id: None,
            tab_id: None,
            target_id: None,
            url: None,
            title: None,
            args_json: json!({ "code": "[redacted]" }).to_string(),
            result_meta: json!({
                "isError": false,
                "cancelled": false,
                "sdkRunId": "sdk-search-url-scrub",
                "contentSummary": "1 block(s)",
            })
            .to_string(),
            duration_ms: 40,
            created_at: Some(base),
            dispatch_id: parent.clone(),
            parent_dispatch_id: None,
            tool_input_token_estimate: 0,
            tool_output_token_estimate: 0,
            token_estimator_version: TOKEN_ESTIMATOR_VERSION,
        });
        state.audit_worker.submit(parent_event).await?;
        state.audit_worker.flush_session(session_id).await?;

        let operations = vec![
            operation_with_page(
                "run:1",
                None,
                "page.goto",
                Some(91),
                base + 10,
                json!({
                    "tabId": 91,
                    "url": "http://127.0.0.1:4173/catalog/search?q=https%3A%2F%2F127.0.0.1%3A4173%2Freset%3Ftoken%3Drosebud%23private",
                    "title": "Search Results"
                }),
            )?,
            operation_with_page(
                "run:2",
                None,
                "page.goto",
                Some(91),
                base + 20,
                json!({
                    "tabId": 91,
                    "url": "http://127.0.0.1:4173/catalog/search?q=check+https%3A%2F%2F127.0.0.1%3A4173%2Freset%3Ftoken%3Drosebud%23private",
                    "title": "Search Results"
                }),
            )?,
            operation_with_page(
                "run:3",
                None,
                "locator.click",
                Some(91),
                base + 30,
                json!({
                    "tabId": 91,
                    "url": "http://127.0.0.1:4173/catalog/books?q=Navigation",
                    "title": "Books Catalog"
                }),
            )?,
            operation_with_page(
                "run:4",
                None,
                "page.title",
                Some(91),
                base + 40,
                json!({
                    "tabId": 91,
                    "url": "http://127.0.0.1:4173/catalog/books?q=phones+under+30000",
                    "title": "Books Catalog"
                }),
            )?,
        ];

        prepare(
            state,
            &started,
            None,
            &operations,
            &parent,
            PageFactRetention::Retain,
        )
        .await
        .record(state, session_id)
        .await;
        state.audit_worker.flush_session(session_id).await?;
        state
            .audit_log
            .record_session_end(session_id, "closed", None)
            .await?;

        let children = state
            .audit_log
            .dispatches_with_parent(parent.as_str())
            .await?;
        assert_eq!(children.len(), 4);
        let facts = state
            .audit_log
            .local_dispatch_page_facts(session_id)
            .await?;
        assert_eq!(facts.len(), 4);
        assert_eq!(facts[&children[0].id].search_term, None);
        assert_eq!(
            facts[&children[1].id].search_term.as_deref(),
            Some("check [removed]")
        );
        assert_eq!(
            facts[&children[2].id].search_term.as_deref(),
            Some("Navigation")
        );
        assert_eq!(
            facts[&children[3].id].search_term.as_deref(),
            Some("phones under 30000")
        );
        let facts_debug = format!("{facts:?}");
        for leaked in ["rosebud", "private", "token=", "/reset"] {
            assert!(
                !facts_debug.contains(leaked),
                "{leaked} leaked into sidecar: {facts_debug}"
            );
        }

        let task = state
            .audit_log
            .get_task(session_id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("missing task"))?;
        let draft = digest::build_with_page_facts(&task, &facts)
            .ok_or_else(|| anyhow::anyhow!("missing draft"))?;
        let draft_json = serde_json::to_string(&draft)?;
        for leaked in ["rosebud", "private", "token=", "/reset"] {
            assert!(
                !draft_json.contains(leaked),
                "{leaked} leaked into draft: {draft_json}"
            );
        }
        assert!(draft_json.contains("check [removed]"), "{draft_json}");
        assert!(draft_json.contains("Navigation"), "{draft_json}");
        assert!(draft_json.contains("phones under 30000"), "{draft_json}");
        Ok(())
    }

    #[tokio::test]
    async fn retain_mode_scrubs_detached_assignments_and_split_tails_in_sidecar_and_draft()
    -> anyhow::Result<()> {
        use crate::api::mcp::{service::ClawMcpService, test_support::desktop_playwright_call};
        use crate::services::skill_draft::digest;

        let call = desktop_playwright_call("run", json!({})).await?;
        let service = ClawMcpService::new(call.state);
        let started = service.ensure_session_started(call.session_id).await?;
        let state = &service.state;
        let session_id = started.session.id().as_str();
        let parent = call.dispatch_id;
        let base = 7_000_i64;

        let parent_event = AuditEvent::without_preview(RecordToolDispatchInput {
            agent_id: started.session.convo_id().as_str().to_owned(),
            slug: started.session.agent().slug().to_owned(),
            agent_label: started.agent_label.clone(),
            session_id: session_id.to_owned(),
            tool_name: "run".to_owned(),
            page_id: None,
            tab_id: None,
            target_id: None,
            url: None,
            title: None,
            args_json: json!({ "code": "[redacted]" }).to_string(),
            result_meta: json!({
                "isError": false,
                "cancelled": false,
                "sdkRunId": "sdk-r7-scrub",
                "contentSummary": "1 block(s)",
            })
            .to_string(),
            duration_ms: 40,
            created_at: Some(base),
            dispatch_id: parent.clone(),
            parent_dispatch_id: None,
            tool_input_token_estimate: 0,
            tool_output_token_estimate: 0,
            token_estimator_version: TOKEN_ESTIMATOR_VERSION,
        });
        state.audit_worker.submit(parent_event).await?;
        state.audit_worker.flush_session(session_id).await?;

        let make_url = |path: &str, q: &str| -> anyhow::Result<String> {
            let mut url = url::Url::parse(&format!("http://127.0.0.1:4173{path}"))?;
            url.query_pairs_mut().append_pair("q", q);
            Ok(url.into())
        };

        let cases = [
            ("page.goto", "/catalog/q-amp", "check &token=rosebud"),
            (
                "page.goto",
                "/catalog/q-bracket",
                "check &filters[name]=rosebud",
            ),
            (
                "page.goto",
                "/catalog/q-spaced-bracket",
                "check &filters[first name]=rosebud",
            ),
            ("page.goto", "/catalog/q-bang", "check &key!=rosebud"),
            (
                "page.goto",
                "/catalog/q-nested",
                "check &filters[user][email]=rosebud",
            ),
            ("page.goto", "/catalog/q-repeated", "check &token[]=rosebud"),
            (
                "page.goto",
                "/catalog/q-encoded-bracket",
                "check %26filters%5Bname%5D%3Drosebud",
            ),
            (
                "page.goto",
                "/catalog/q-hash",
                "check #access_token=rosebud",
            ),
            (
                "page.goto",
                "/catalog/q-hash-bracket",
                "check #user[name]=rosebud",
            ),
            (
                "page.goto",
                "/catalog/q-reset",
                "reset#access_token=rosebud",
            ),
            (
                "page.goto",
                "/catalog/q-split-assign",
                "check https://127.0.0.1/my report#access_token=rosebud",
            ),
            (
                "page.goto",
                "/catalog/q-split-hash",
                "check https://127.0.0.1/my report#rosebud",
            ),
            (
                "page.goto",
                "/catalog/q-split-query",
                "check https://127.0.0.1/my report?rosebud",
            ),
            (
                "page.goto",
                "/catalog/q-triple",
                "https%253A%252F%252F127.0.0.1%252Freset%253Ftoken%253Drosebud",
            ),
            ("locator.click", "/catalog/code", "C# async #1 guide"),
            ("page.title", "/catalog/rd", "R&D &str x&=1"),
            ("page.title", "/catalog/books", "Navigation"),
        ];
        let mut operations = Vec::with_capacity(cases.len());
        for (idx, (method, path, raw)) in cases.iter().enumerate() {
            operations.push(operation_with_page(
                &format!("run:{}", idx + 1),
                None,
                method,
                Some(93),
                base + ((idx as i64 + 1) * 10),
                json!({
                    "tabId": 93,
                    "url": make_url(path, raw)?,
                    "title": raw,
                }),
            )?);
        }

        prepare(
            state,
            &started,
            None,
            &operations,
            &parent,
            PageFactRetention::Retain,
        )
        .await
        .record(state, session_id)
        .await;
        state.audit_worker.flush_session(session_id).await?;
        state
            .audit_log
            .record_session_end(session_id, "closed", None)
            .await?;

        let children = state
            .audit_log
            .dispatches_with_parent(parent.as_str())
            .await?;
        assert_eq!(children.len(), cases.len());
        let facts = state
            .audit_log
            .local_dispatch_page_facts(session_id)
            .await?;
        assert_eq!(facts.len(), cases.len());
        let facts_debug = format!("{facts:?}");
        for leaked in ["rosebud", "access_token", "token="] {
            assert!(
                !facts_debug.contains(leaked),
                "{leaked} leaked into sidecar: {facts_debug}"
            );
        }
        assert_eq!(facts[&children[9].id].title, None);
        assert_eq!(facts[&children[9].id].search_term, None);
        assert_eq!(facts[&children[13].id].title, None);
        assert_eq!(facts[&children[13].id].search_term, None);
        assert_eq!(
            facts[&children[14].id].title.as_deref(),
            Some("C# async #1 guide")
        );
        assert_eq!(
            facts[&children[15].id].search_term.as_deref(),
            Some("R&D &str x&=1")
        );

        let db_path = state
            .config
            .browserclaw_dir
            .join(crate::db::DATABASE_FILENAME);
        let reopened_db = crate::db::Database::open(&db_path).await?;
        let reopened_audit = crate::db::audit_log::AuditLog::new(reopened_db);
        let reopened_facts = reopened_audit.local_dispatch_page_facts(session_id).await?;
        assert_eq!(reopened_facts.len(), cases.len());
        let reopened_debug = format!("{reopened_facts:?}");
        for leaked in ["rosebud", "access_token", "token=", "first name", "&key!="] {
            assert!(
                !reopened_debug.contains(leaked),
                "{leaked} persisted after SQLite reopen: {reopened_debug}"
            );
        }

        let task = state
            .audit_log
            .get_task(session_id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("missing task"))?;
        let draft = digest::build_with_page_facts(&task, &facts)
            .ok_or_else(|| anyhow::anyhow!("missing draft"))?;
        let draft_json = serde_json::to_string(&draft)?;
        for leaked in ["rosebud", "access_token", "token="] {
            assert!(
                !draft_json.contains(leaked),
                "{leaked} leaked into draft: {draft_json}"
            );
        }
        assert!(
            draft
                .pages
                .iter()
                .any(|page| page.title == "C# async #1 guide"),
            "{:?}",
            draft.pages
        );
        assert!(
            draft
                .steps
                .iter()
                .any(|step| step.contains("C# async #1 guide")),
            "{:?}",
            draft.steps
        );
        assert!(
            draft
                .fields
                .iter()
                .any(|field| field.value.as_deref() == Some("R&D &str x&=1")),
            "{:?}",
            draft.fields
        );
        assert!(
            draft
                .fields
                .iter()
                .any(|field| field.value.as_deref() == Some("Navigation")),
            "{:?}",
            draft.fields
        );
        Ok(())
    }
}
