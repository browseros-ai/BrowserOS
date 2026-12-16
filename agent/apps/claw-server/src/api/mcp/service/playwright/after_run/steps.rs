//! Projects SDK operations into redacted cockpit rows under the host run dispatch.
//! Rows contain metadata only. The SDK owns execution and remains the
//! source of step timing and outcomes, including failed and cancelled operations.
//! The same bounded read supplies advisory labels for sent writes to foreign tabs.

use super::super::super::StartedSession;
use crate::api::mcp::page_naming::page_for_tab;
use crate::{
    AppState,
    db::audit_log::RecordToolDispatchInput,
    ids::DispatchId,
    services::{
        audit::AuditEvent,
        neo::{OperationOutcome, RunOperation, RunOutcome},
        screenshots::{PendingJpeg, StepPicture},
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

pub(in crate::api::mcp::service::playwright) async fn prepare(
    state: &AppState,
    started: &StartedSession,
    outcome: Option<&RunOutcome>,
    operations: &[RunOperation],
    parent: &DispatchId,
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
            let page = operation.tab_id.and_then(|tab| pages.get(&tab));
            let page_id = page.map(|(id, _)| i64::from(id.0));
            let site_host = page.and_then(|(_, site)| site.as_deref());
            let event = AuditEvent::without_preview(RecordToolDispatchInput {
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
            api::mcp::{service::ClawMcpService, test_support::tool_call},
            services::flow::compose::Mode,
        };
        use neo_server::hosted::HostHandler;
        use neo_trace::{OperationId, RunId};

        let call = tool_call("run", json!({})).await?;
        let service = ClawMcpService::new(call.state);
        let started = service.ensure_session_started(call.session_id).await?;
        let host = |mode| {
            RunHost::new(
                service.page_actions(),
                &started,
                started.session.child_token(),
                Some(FlowRun::new(mode, Default::default())),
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
        prepare(state, &started, None, &operations, &parent)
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
        use crate::{api::mcp::test_support::tool_call, services::audit::tests::event};
        use tokio::time::timeout;

        let state = tool_call("run", json!({})).await?.state;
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
                test_support::{ProfileConnection, current_session, tool_call},
            },
            db::audit_log::ListDispatchesQuery,
        };
        use std::{sync::atomic::Ordering, time::Duration};

        let call = tool_call("run", json!({})).await?;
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
            prepare(&state, &started, None, &operations, &parent),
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
}
