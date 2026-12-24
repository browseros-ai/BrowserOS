use crate::{
    api::mcp::dispatch::{ToolCall, ToolObserver, ToolObserverContext, extract_page_id},
    db::{
        audit_log::{RecordToolDispatchInput, redacted_args_json, result_meta},
        profile_marks::{self, ProfileMark},
    },
    services::{
        audit::{AuditEvent, AuditPreview},
        flow::compose::is_flow_script,
        sessions::Session,
    },
};
use browseros_core::PageId;
use browseros_mcp::{
    ToolResult,
    token_estimate::{
        TOKEN_ESTIMATOR_VERSION, estimate_tool_input_tokens, estimate_tool_output_tokens,
    },
};
use futures_util::future::BoxFuture;
use serde_json::Value;
use std::sync::Arc;
use tracing::warn;

const AUDIT_IDENTITY_TEXT_MAX: usize = 512;
const AUDIT_TOOL_NAME_MAX: usize = 128;
const AUDIT_TARGET_ID_MAX: usize = 512;
const AUDIT_URL_MAX: usize = 4096;
const AUDIT_TITLE_MAX: usize = 1024;

/** Converts the final tool outcome into a bounded event and admits it to the audit worker. */
pub fn apply(context: ToolObserverContext<'_>) -> BoxFuture<'_, anyhow::Result<()>> {
    Box::pin(async move {
        let Some(event) = build_event(
            context.call,
            context.result,
            context.duration_ms,
            context.cancelled,
        )
        .await
        else {
            return Ok(());
        };
        context.call.state.audit_worker.submit(event).await?;
        Ok(())
    })
}

async fn build_event(
    call: &ToolCall,
    result: &ToolResult,
    duration_ms: i64,
    cancelled: bool,
) -> Option<AuditEvent> {
    let Some(identity) = &call.identity else {
        warn!(
            tool = call.tool().name,
            session_id = %call.session_id,
            "cockpit dispatch missing identity"
        );
        return None;
    };
    // An ephemeral session is a handle-less probe, not a task: recording its dispatch would
    // give it a task row, the orphan this path exists to stop. The tool still runs.
    if identity.session.is_ephemeral() {
        return None;
    }
    let page_id = extract_page_id(call);
    let live = match (&call.browser_session, page_id) {
        (Some(browser), Some(page_id)) => browser.pages.get_info(PageId(page_id)).await,
        _ => None,
    }
    .or_else(|| call.page_snapshot.clone());
    // A sensitive dispatch skips its screenshot: a password or payment form would
    // otherwise sit on disk as an image beside the redacted args.
    let audit_hints = result.audit_hints.as_ref();
    let skip_screenshot = audit_hints.is_some_and(|hints| hints.skip_screenshot);
    Some(AuditEvent {
        input: RecordToolDispatchInput {
            agent_id: bounded_text(
                identity.session.convo_id().as_str(),
                AUDIT_IDENTITY_TEXT_MAX,
            ),
            slug: bounded_text(identity.agent.slug(), AUDIT_IDENTITY_TEXT_MAX),
            agent_label: bounded_text(&identity.agent_label, AUDIT_IDENTITY_TEXT_MAX),
            session_id: call.session_id.as_str().to_string(),
            tool_name: bounded_text(call.tool().name, AUDIT_TOOL_NAME_MAX),
            page_id: page_id.map(i64::from),
            tab_id: live.as_ref().map(|page| page.tab_id.0),
            target_id: live
                .as_ref()
                .map(|page| bounded_text(page.target_id.as_str(), AUDIT_TARGET_ID_MAX)),
            url: live
                .as_ref()
                .map(|page| bounded_text(&page.url, AUDIT_URL_MAX)),
            title: live
                .as_ref()
                .map(|page| bounded_text(&page.title, AUDIT_TITLE_MAX)),
            args_json: redacted_args_json(&call.raw_args, audit_hints),
            result_meta: with_profile_mark(
                tool_result_meta(result, cancelled),
                profile_mark(call, result),
            ),
            duration_ms,
            created_at: Some(call.started_at_ms),
            dispatch_id: call.dispatch_id.clone(),
            parent_dispatch_id: None,
            tool_input_token_estimate: estimate_tool_input_tokens(call.tool().name, &call.raw_args),
            tool_output_token_estimate: estimate_tool_output_tokens(&result.content),
            token_estimator_version: TOKEN_ESTIMATOR_VERSION,
        },
        preview: if skip_screenshot {
            None
        } else {
            Some(preview_callback(call, &identity.session))
        },
        run_source: None,
        page_fact: None,
    })
}

/// Desktop audit keeps only the submitted script. Generated flows
/// embed skill inputs, and even a script that never ran may contain credentials.
pub(in crate::api::mcp) fn local_run_source(args: &Value) -> Option<String> {
    // Bound the worker queue like the run journal. Never offer partial code to copy.
    const MAX_SOURCE_BYTES: usize = 64 * 1024;
    let code = args.get("code")?.as_str()?;
    if code.len() > MAX_SOURCE_BYTES
        || code.trim().is_empty()
        || is_flow_script(code)
        || browseros_mcp::tools::sensitive::source_may_hold_secrets(code)
    {
        return None;
    }
    Some(code.to_owned())
}

fn preview_callback(call: &ToolCall, session: &Arc<Session>) -> AuditPreview {
    let session = Arc::downgrade(session);
    let visuals = Arc::downgrade(&call.state.visuals);
    let screenshots = Arc::downgrade(&call.state.screenshots);
    Arc::new(move |session_id, row_id| {
        let session = session.clone();
        let visuals = visuals.clone();
        let screenshots = screenshots.clone();
        Box::pin(async move {
            let (Some(session), Some(visuals), Some(screenshots)) =
                (session.upgrade(), visuals.upgrade(), screenshots.upgrade())
            else {
                return Ok(false);
            };
            let Some(bytes) = visuals.capture_for_session(&session).await? else {
                return Ok(false);
            };
            screenshots.write(&session_id, row_id, &bytes).await?;
            Ok(true)
        })
    })
}

/// A task bound to a profile can be stopped by a change of plan.
fn profile_mark(call: &ToolCall, result: &ToolResult) -> Option<ProfileMark> {
    if !result.is_error {
        return None;
    }
    let view = call.view.as_ref()?;
    if matches!(
        view.admission_error(),
        Some(browseros_core::error::TargetError::ProfileWithheld { .. })
    ) {
        return Some(ProfileMark::Stopped);
    }
    None
}

fn with_profile_mark(meta: String, mark: Option<ProfileMark>) -> String {
    let Some(mark) = mark else {
        return meta;
    };
    match serde_json::from_str::<Value>(&meta) {
        Ok(Value::Object(mut fields)) => {
            fields.insert(profile_marks::KEY.to_string(), Value::from(mark.as_str()));
            Value::Object(fields).to_string()
        }
        _ => meta,
    }
}

fn tool_result_meta(result: &ToolResult, cancelled: bool) -> String {
    match result.structured_content.as_ref() {
        Some(structured_content) => result_meta(
            cancelled || result.is_error,
            cancelled,
            structured_content,
            result.content.len(),
        ),
        None => result_meta(
            cancelled || result.is_error,
            cancelled,
            &Value::Null,
            result.content.len(),
        ),
    }
}

fn bounded_text(value: &str, max_bytes: usize) -> String {
    if value.len() <= max_bytes {
        return value.to_string();
    }
    let mut end = max_bytes.saturating_sub(1);
    while !value.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    format!("{}~", &value[..end])
}

const _: ToolObserver = apply;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::audit_log::ListDispatchesQuery;
    use browseros_mcp::token_estimate::{
        TOKEN_ESTIMATOR_VERSION, estimate_tool_input_tokens, estimate_tool_output_tokens,
    };
    use rmcp::model::ContentBlock;
    use serde_json::json;

    #[tokio::test]
    async fn records_ordinary_errors_and_cancellations() -> anyhow::Result<()> {
        let call = crate::api::mcp::test_support::pipeline_call(
            "navigate",
            json!({ "page": 1, "action": "back" }),
        )
        .await?;
        let failed = ToolResult::error("failed");
        apply(ToolObserverContext {
            call: &call,
            result: &failed,
            cancelled: false,
            duration_ms: 4,
        })
        .await?;

        let cancelled = ToolResult {
            content: vec![ContentBlock::text("Operation cancelled by the User")],
            is_error: true,
            structured_content: Some(json!({
                "cancellationReason": "Operation cancelled by the User",
                "cancellationKind": "cockpit.operator-cancelled"
            })),
            audit_hints: None,
        };
        apply(ToolObserverContext {
            call: &call,
            result: &cancelled,
            cancelled: true,
            duration_ms: 5,
        })
        .await?;
        call.state
            .audit_worker
            .flush_session(call.session_id.as_str())
            .await?;

        let rows = call
            .state
            .audit_log
            .list_dispatches(ListDispatchesQuery::default())
            .await?
            .rows;
        assert_eq!(rows.len(), 2);
        assert!(
            rows.iter()
                .all(|row| row.token_estimator_version == TOKEN_ESTIMATOR_VERSION)
        );
        assert!(rows.iter().all(|row| {
            row.tool_input_token_estimate
                == estimate_tool_input_tokens(call.tool().name, &call.raw_args)
        }));
        assert_eq!(
            rows[0].tool_output_token_estimate,
            estimate_tool_output_tokens(&cancelled.content)
        );
        assert_eq!(
            rows[1].tool_output_token_estimate,
            estimate_tool_output_tokens(&failed.content)
        );
        assert!(rows.iter().all(|row| {
            row.result_meta
                .as_deref()
                .is_some_and(|meta| meta.contains("\"isError\":true"))
        }));
        Ok(())
    }

    #[tokio::test]
    async fn event_bounds_variable_size_fields_before_submission() -> anyhow::Result<()> {
        let mut call = crate::api::mcp::test_support::pipeline_call(
            "act",
            json!({ "value": "x".repeat(9000) }),
        )
        .await?;
        call.page_snapshot = Some(browseros_core::pages::PageInfo {
            page_id: PageId(7),
            tab_id: browseros_core::TabId(8),
            target_id: browseros_core::TargetId::from("t".repeat(9000)),
            url: "u".repeat(9000),
            title: "i".repeat(9000),
            is_active: true,
            is_loading: false,
            load_progress: 1.0,
            is_pinned: false,
            window_id: None,
            index: None,
            group_id: None,
            browser_profile_id: None,
            live_browser_context_id: None,
        });
        let result = ToolResult::text(
            "x".repeat(9000),
            Some(json!({
                "x".repeat(9000): "y"
            })),
        );
        let event = build_event(&call, &result, 1, false)
            .await
            .ok_or_else(|| anyhow::anyhow!("event missing"))?;

        assert!(event.input.args_json.len() <= 4096);
        assert!(event.input.result_meta.len() <= 4096);
        assert!(
            event
                .input
                .target_id
                .as_deref()
                .is_some_and(|value| value.len() <= 512)
        );
        assert!(
            event
                .input
                .url
                .as_deref()
                .is_some_and(|value| value.len() <= 4096)
        );
        assert!(
            event
                .input
                .title
                .as_deref()
                .is_some_and(|value| value.len() <= 1024)
        );
        Ok(())
    }

    #[tokio::test]
    async fn sensitive_dispatch_redacts_args_and_skips_screenshot() -> anyhow::Result<()> {
        let call = crate::api::mcp::test_support::pipeline_call(
            "act",
            json!({ "page": 1, "kind": "fill", "ref": "e1", "value": "hunter2" }),
        )
        .await?;
        let result = ToolResult {
            content: vec![ContentBlock::text("ok (fill)")],
            is_error: false,
            structured_content: Some(json!({ "kind": "fill" })),
            audit_hints: Some(browseros_mcp::AuditHints {
                sensitive_refs: vec!["e1".to_string()],
                redact_all_values: false,
                skip_screenshot: true,
            }),
        };

        let event = build_event(&call, &result, 1, false)
            .await
            .ok_or_else(|| anyhow::anyhow!("event missing"))?;

        assert!(event.input.args_json.contains("[redacted]"));
        assert!(!event.input.args_json.contains("hunter2"));
        // A sensitive dispatch is never screenshotted.
        assert!(event.preview.is_none());
        Ok(())
    }

    #[test]
    fn run_source_excludes_sensitive_generated_and_incomplete_scripts() {
        for invalid in [
            json!({}),
            json!({"code": 1}),
            json!({"code": " "}),
            json!({"code": "/*__ultrafast__*/ return inputs"}),
            json!({"code": "await page.getByLabel('Password').fill('synthetic')"}),
            json!({"code": "a".repeat(64 * 1024 + 1)}),
        ] {
            assert_eq!(local_run_source(&invalid), None);
        }
    }

    #[tokio::test]
    async fn ordinary_dispatch_keeps_its_value_and_screenshot() -> anyhow::Result<()> {
        let call = crate::api::mcp::test_support::pipeline_call(
            "act",
            json!({ "page": 1, "kind": "fill", "ref": "e1", "value": "london" }),
        )
        .await?;
        let result = ToolResult {
            content: vec![ContentBlock::text("ok (fill)")],
            is_error: false,
            structured_content: Some(json!({ "kind": "fill" })),
            audit_hints: None,
        };

        let event = build_event(&call, &result, 1, false)
            .await
            .ok_or_else(|| anyhow::anyhow!("event missing"))?;

        // No hints: the ledger is unchanged and the screenshot is still attached.
        assert!(event.input.args_json.contains("london"));
        assert!(event.preview.is_some());
        Ok(())
    }
}
