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
        screenshots::StepPicture,
    },
};
use browseros_core::TabId;
use browseros_mcp::token_estimate::TOKEN_ESTIMATOR_VERSION;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use tokio::sync::oneshot;

struct PendingStep {
    event: AuditEvent,
    jpeg: Option<oneshot::Receiver<Vec<u8>>>,
}

/// A run's reply notes and deferred child rows share one deadline. The caller
/// records the parent first, then publishes these children through the audit actor.
pub(in crate::api::mcp::service::playwright) struct PendingSteps {
    pub notes: Vec<String>,
    events: Vec<PendingStep>,
    began: std::time::Instant,
    deadline: tokio::time::Instant,
}

impl PendingSteps {
    /// The flush acknowledges the parent's database write, including failures.
    /// FIFO admission alone would allow orphan children after a failed parent insert.
    pub(in crate::api::mcp::service::playwright) async fn record(
        self,
        state: &AppState,
        session_id: &str,
    ) {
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
        match tokio::time::timeout_at(self.deadline, publish).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => tracing::warn!(%error, "SDK child audit publication skipped"),
            Err(_) => tracing::warn!("SDK child audit publication timed out"),
        }
        tracing::debug!(
            elapsed_us = u64::try_from(self.began.elapsed().as_micros()).unwrap_or(u64::MAX),
            "SDK run steps publication completed"
        );
    }
}

pub(in crate::api::mcp::service::playwright) async fn prepare(
    state: &AppState,
    started: &StartedSession,
    outcome: &RunOutcome,
    operations: &[RunOperation],
    parent: &DispatchId,
) -> PendingSteps {
    let began = std::time::Instant::now();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
    let cancel = started.session.child_token();
    let mut notes = Vec::new();
    // Bound projection and publication together. A congested audit queue or
    // session shutdown must not hold a completed SDK reply indefinitely.
    let projection = async {
        let mut events = Vec::new();
        // Tab claims have already reconciled the SDK's holders. Only execution
        // metadata selects affected tabs; the ownership lookup never gates access.
        notes = foreign_write_notice(state, started, operations)
            .await
            .into_iter()
            .collect();
        let browser = state.browser.session().await;
        if let Some(browser) = &browser {
            // The SDK navigates on another CDP connection. Refresh the host's
            // cached URLs once before reducing them to host names.
            let _ = browser.pages.list().await;
        }
        let owned = state
            .sessions
            .ownership()
            .owned_pages(started.session.convo_id())
            .await;
        for operation in projected_operations(operations) {
            let page = match (&browser, operation.tab_id) {
                (Some(browser), Some(tab)) => browser.pages.get_info_by_tab(TabId(tab)).await,
                _ => None,
            };
            let page_id = page.as_ref().map(|page| i64::from(page.page_id.0));
            // Skill drafts need a site, but SDK audit rows must never retain a
            // path, query, title or script value. Read only the host's registry.
            let site_host = page.as_ref().and_then(|page| site_host(&page.url));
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
                result_meta: json!({
                    "isError": matches!(operation.outcome, Some(OperationOutcome::Error)),
                    "cancelled": matches!(operation.outcome, Some(OperationOutcome::Cancelled)),
                    "siteHost": site_host,
                })
                .to_string(),
                duration_ms: operation.duration_ms.unwrap_or(0).max(0),
                created_at: Some(operation.started_at),
                dispatch_id: DispatchId::new(),
                parent_dispatch_id: Some(parent.clone()),
                // Child rows describe internal work, not extra MCP traffic.
                tool_input_token_estimate: 0,
                tool_output_token_estimate: 0,
                token_estimator_version: TOKEN_ESTIMATOR_VERSION,
            });
            let jpeg = state
                .neo
                .take_screenshot(&operation.id)
                .filter(|_| page.is_some_and(|page| owned.contains(&page.page_id)));
            events.push(PendingStep { event, jpeg });
        }
        events
    };
    let events = tokio::select! {
        biased;
        () = cancel.cancelled() => Vec::new(),
        result = tokio::time::timeout_at(deadline, projection) => {
            result.unwrap_or_else(|_| {
                tracing::warn!("SDK child audit projection timed out");
                Vec::new()
            })
        }
    };
    tracing::debug!(
        run_id = outcome.run_id,
        elapsed_us = u64::try_from(began.elapsed().as_micros()).unwrap_or(u64::MAX),
        "SDK run steps projection completed"
    );
    PendingSteps {
        notes,
        events,
        began,
        deadline,
    }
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
    async fn replay_publishes_before_capture_and_expires_with_the_session() -> anyhow::Result<()> {
        use crate::{
            api::{http::audit::sweep_audit_retention, mcp::test_support::tool_call},
            services::audit::tests::event,
        };
        use tokio::time::{Duration, Instant, timeout};

        let state = tool_call("run", json!({})).await?.state;
        let parent = DispatchId::new();
        let mut event = event("s1", "input.click");
        event.input.parent_dispatch_id = Some(parent.clone());
        let (camera, jpeg) = oneshot::channel();
        let steps = PendingSteps {
            events: vec![PendingStep {
                event,
                jpeg: Some(jpeg),
            }],
            notes: Vec::new(),
            began: std::time::Instant::now(),
            deadline: Instant::now() + Duration::from_secs(30),
        };

        timeout(Duration::from_secs(3), steps.record(&state, "s1")).await?;
        let rows = state
            .audit_log
            .dispatches_with_parent(parent.as_str())
            .await?;
        assert_eq!(rows.len(), 1);
        assert!(!rows[0].has_screenshot);
        let id = rows[0].id;
        let bytes = vec![255, 216, 255];
        assert!(camera.send(bytes.clone()).is_ok());
        timeout(Duration::from_secs(3), async {
            while !state.audit_log.session_owns_screenshot("s1", id).await? {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            anyhow::Ok(())
        })
        .await??;
        assert_eq!(state.screenshots.read("s1", id).await?, bytes);
        assert!(state.screenshots.read("other", id).await.is_err());

        let future = crate::clock::now_epoch_ms() + 8 * 86_400_000;
        let swept = sweep_audit_retention(&state, future).await?;
        assert_eq!(swept.screenshots_deleted, 1);
        assert!(!state.screenshots.path_for("s1", id).exists());
        assert!(state.screenshots.read("s1", id).await.is_err());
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
