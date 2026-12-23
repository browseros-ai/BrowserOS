//! Desktop Playwright runs bypass the old script dispatcher. The SDK owns execution;
//! this boundary owns session correlation, cancellation and a redacted host audit row.

use super::super::{ClawMcpService, StartedSession};
use super::{after_run, before_run, dialect};
use crate::api::mcp::{
    dispatch::linked_cancel_token,
    observers::{audit::local_run_source, run_failure},
};
use crate::{
    db::audit_log::{RecordToolDispatchInput, SDK_RUN_ID_KEY},
    ids::DispatchId,
    services::{
        audit::AuditEvent,
        neo::{RunCall, RunStatus},
    },
};
use browseros_mcp::token_estimate::{
    TOKEN_ESTIMATOR_VERSION, estimate_tool_input_tokens, estimate_tool_output_tokens,
};
use rmcp::model::{CallToolResult, ContentBlock, JsonObject};
use serde_json::{Value, json};
use std::time::Instant;
use tokio_util::sync::CancellationToken;

/// Prepare the window, forward, reconcile tabs/naming and prepare reply notes.
/// Persist the parent before publishing children so every visible child has its run.
/// Dropping the engine future cancels the SDK waiter on its private runtime.
pub(in crate::api::mcp::service) async fn call(
    service: &ClawMcpService,
    started: &StartedSession,
    args: JsonObject,
    ct: CancellationToken,
) -> CallToolResult {
    let dispatch_id = DispatchId::new();
    let dispatch_cancel = CancellationToken::new();
    let cancel = linked_cancel_token(
        started.session.child_token(),
        ct.clone(),
        dispatch_cancel.clone(),
    );
    let _cancel_on_drop = cancel.clone().drop_guard();
    if !started
        .session
        .try_register_dispatch(dispatch_id.clone(), dispatch_cancel.clone())
        .await
    {
        return CallToolResult::error(vec![ContentBlock::text(
            "BrowserOS neo session is no longer live",
        )]);
    }
    let run = execute(
        &service.page_actions(),
        started,
        args,
        &cancel,
        dispatch_id.clone(),
        None,
    )
    .await;
    // Stop can still win during audit publication. The linked token forwards
    // request and takeover cancellation on separate tasks, so check the sources.
    let completed = started.session.finish_dispatch(&dispatch_id).await;
    if !completed && started.session.operator_stop_requested() {
        return CallToolResult::error(vec![ContentBlock::text("Operation cancelled by the User")]);
    }
    if completed
        && !ct.is_cancelled()
        && !dispatch_cancel.is_cancelled()
        && !cancel.is_cancelled()
        && let Some(status) = run.status
    {
        run_failure::apply_playwright(
            &service.state,
            status,
            &run.input,
            &run.result,
            run.duration_ms,
        )
        .await;
    }
    run.result
}

struct ExecutedRun {
    result: CallToolResult,
    status: Option<RunStatus>,
    input: Value,
    duration_ms: i64,
}

/// The session dispatch belongs to the outer caller. Each script gets its own SDK
/// lifetime and audit row, including scripts run inside a waiting host callback.
async fn execute(
    actions: &super::super::PageActions,
    started: &StartedSession,
    args: JsonObject,
    cancel: &CancellationToken,
    dispatch_id: DispatchId,
    flow: Option<super::host::FlowRun>,
) -> ExecutedRun {
    let state = &actions.state;
    let is_flow = flow.is_some();
    let journal_enabled = state.ultrafast_enabled();
    let began = Instant::now();
    let created_at = crate::clock::now_epoch_ms();
    let input = Value::Object(args.clone());
    let input_tokens = estimate_tool_input_tokens("run", &input);
    let binding = match actions.resolve_target(started.session.id()).await {
        Ok(binding) => binding,
        Err(error) => {
            return ExecutedRun {
                result: CallToolResult::error(vec![ContentBlock::text(error.to_string())]),
                status: None,
                input,
                duration_ms: 0,
            };
        }
    };
    // Bind both reads and reply publication to the same logical MCP task as
    // catalog dispatch, even when a reconnect replaces the live session id.
    let task = state.targets.canonical_task(started.session.id()).await;
    let mut run_actions = actions.with_frozen_target(binding.clone());
    run_actions.output_files = actions.output_files.for_session(task.as_str());
    let host = std::sync::Arc::new(super::host::RunHost::new(
        run_actions,
        started,
        cancel.clone(),
        flow,
        created_at,
    ));
    let call = RunCall {
        host: Some(host.clone()),
        args,
        task: Some(
            actions
                .sdk_task
                .clone()
                .unwrap_or_else(|| state.neo.current_task(started.session.convo_id())),
        ),
        host_data: json!({
            "session": started.session.id().as_str(),
            "client": started.session.client_name(),
        }),
        withheld: state.withheld_features(),
        target: neo_server::hosted::RunTarget::Scoped(binding.clone()),
    };
    let source_sensitive = input["code"]
        .as_str()
        .is_some_and(browseros_mcp::tools::sensitive::source_may_hold_secrets);
    let mut window_note = None;
    let mut outcome = tokio::select! {
        biased;
        () = cancel.cancelled() => None,
        outcome = async {
            window_note = before_run::ensure_window(state).await;
            state.neo.run_with_store(call, (!is_flow).then_some(&host.outputs), || {
                source_sensitive || host.sensitive() || cancel.is_cancelled()
            }).await
        } => Some(outcome),
    };
    let status = match &outcome {
        None => Some(RunStatus::Cancelled),
        Some(Ok(outcome)) => Some(outcome.status),
        Some(Err(_)) => None,
    };
    let cancelled = status == Some(RunStatus::Cancelled);
    // A queued operation can outlive both the script and the document hold.
    // Close this run's replay readers before any step can claim a late picture.
    if host.sensitive()
        && let Some(Ok(run)) = &mut outcome
    {
        run.pictures = None;
    }
    let run = outcome.as_ref().and_then(|result| result.as_ref().ok());
    // A later close can replace a creation in the final task list. Keep the
    // first live declaration for History even when that happens.
    let live_name = host.events.task_name();
    let task_name = live_name
        .map(str::to_owned)
        .or_else(|| run.and_then(after_run::naming::created_task_name));
    let sdk_run_id = run.map(|run| run.run_id.clone());
    let mut operations = Vec::new();
    let mut notes = Vec::new();
    if let Some(outcome) = run {
        state
            .neo
            .observe_tasks(started.session.convo_id(), &outcome.tasks);
        // The census fallback and audit projection share one bounded SDK snapshot.
        operations = tokio::select! {
            biased;
            () = cancel.cancelled() => Vec::new(),
            result = tokio::time::timeout(
                std::time::Duration::from_secs(3),
                state.neo.operations(outcome),
            ) => result.unwrap_or_else(|_| {
                tracing::warn!("SDK run metadata read timed out");
                Vec::new()
            }),
        };
        // A queued rename already owns the title write. Do not race it or
        // spend an unnamed-session reminder while it waits for placement.
        let naming_notes = if live_name.is_some() {
            Vec::new()
        } else {
            after_run::naming::apply(state, started, outcome, binding.as_ref()).await
        };
        notes = after_run::tabs::apply(state, started, &operations, &host.events).await;
        notes.extend(naming_notes);
    }
    host.collect(&mut operations);
    // The bridge observes computed names before validation. A dropped SDK
    // waiter can race that notification, so never retain a cancelled script.
    let sensitive = host.sensitive() || cancelled || source_sensitive;
    // Withhold private page facts for hosted runs, replay flows (either via the flow
    // entrypoint or a composed flow script), missing source, and scripts matching the
    // static secret detector so only eligible desktop authoring runs persist sidecar rows.
    let page_facts = if state.config.mode.is_hosted()
        || is_flow
        || sensitive
        || input["code"]
            .as_str()
            .is_none_or(crate::services::flow::compose::is_flow_script)
    {
        after_run::steps::PageFactRetention::Withhold
    } else {
        after_run::steps::PageFactRetention::Retain
    };
    let mut pending_steps =
        after_run::steps::prepare(state, started, run, &operations, &dispatch_id, page_facts).await;
    let mut result = match outcome {
        Some(Ok(outcome)) => {
            let mut reply = outcome.reply;
            if outcome.status == RunStatus::Error
                && let Some(code) = input["code"].as_str()
            {
                dialect::explain(&mut reply, code);
            }
            reply
                .content
                .extend(notes.into_iter().map(ContentBlock::text));
            reply
        }
        Some(Err(error)) => CallToolResult::error(vec![ContentBlock::text(error.to_string())]),
        None => CallToolResult::error(vec![ContentBlock::text("run was cancelled")]),
    };
    result
        .content
        .extend(pending_steps.notes.drain(..).map(ContentBlock::text));
    result.content.extend(window_note.map(ContentBlock::text));
    let duration_ms = i64::try_from(began.elapsed().as_millis()).unwrap_or(i64::MAX);
    if journal_enabled
        && state.ultrafast_enabled()
        && !sensitive
        && !cancel.is_cancelled()
        && sdk_run_id.is_some()
        && let Some(code) = input["code"].as_str()
        && let Some(entry) = super::journal::entry(
            &operations,
            &dispatch_id,
            duration_ms,
            code,
            result.is_error.unwrap_or(false),
        )
        && crate::api::mcp::observers::journal::append(
            state.config.browserclaw_dir.clone(),
            started.session.id().as_str().to_owned(),
            entry,
        )
        .await
        .is_err()
    {
        tracing::warn!("Could not append the Playwright run journal");
    }
    // The SDK bypasses the catalog observer. Attach source through the same
    // desktop-only path, keeping scripts and return values out of shared rows.
    let mut event = AuditEvent::without_preview(RecordToolDispatchInput {
        agent_id: started.session.convo_id().as_str().to_string(),
        slug: started.session.agent().slug().to_string(),
        agent_label: started.agent_label.clone(),
        session_id: started.session.id().as_str().to_string(),
        tool_name: "run".to_string(),
        page_id: None,
        tab_id: None,
        target_id: None,
        url: None,
        title: None,
        args_json: json!({"code": "[redacted]"}).to_string(),
        result_meta: json!({
            "isError": result.is_error.unwrap_or(false),
            "cancelled": cancelled,
            (SDK_RUN_ID_KEY): sdk_run_id,
            "taskName": if sensitive { None } else { task_name },
            "contentSummary": format!("{} block(s)", result.content.len()),
        })
        .to_string(),
        duration_ms,
        created_at: Some(created_at),
        dispatch_id: dispatch_id.clone(),
        parent_dispatch_id: None,
        tool_input_token_estimate: input_tokens,
        tool_output_token_estimate: estimate_tool_output_tokens(&result.content),
        token_estimator_version: TOKEN_ESTIMATOR_VERSION,
    });
    // A raw summary can also appear as a literal in the local source copy.
    // Check entered callbacks for indirect calls and source for scripts that failed early.
    if !sensitive
        && !operations
            .iter()
            .any(|op| op.name.audit_name() == super::super::NAME_SESSION_TOOL_NAME)
        && !input["code"]
            .as_str()
            .is_some_and(|code| code.contains("describeTask"))
    {
        event.run_source = local_run_source(state.config.mode, &input);
    }
    match state.audit_worker.submit(event).await {
        Ok(()) => {
            pending_steps
                .record(state, started.session.id().as_str())
                .await;
        }
        Err(error) => tracing::warn!(%error, "Playwright run audit admission failed"),
    }
    ExecutedRun {
        result,
        status,
        // The failure reporter must not receive private source either.
        input: if sensitive { Value::Null } else { input },
        duration_ms,
    }
}

pub(in crate::api::mcp::service) async fn flow(
    actions: &super::super::PageActions,
    started: &StartedSession,
    code: String,
    mode: crate::services::flow::compose::Mode,
    cancel: CancellationToken,
) -> crate::services::flow::outcome::Outcome {
    use crate::services::flow::{
        compose::Mode,
        outcome::{self, Outcome},
    };
    use std::sync::Arc;

    let barrier = Arc::default();
    let args = JsonObject::from_iter([
        ("code".into(), Value::String(code)),
        (
            "timeout".into(),
            json!(
                actions
                    .state
                    .config
                    .behavior
                    .run_policy
                    .wall_timeout()
                    .as_millis()
            ),
        ),
    ]);
    let reply = execute(
        actions,
        started,
        args,
        &cancel,
        DispatchId::new(),
        Some(super::host::FlowRun::new(mode, Arc::clone(&barrier))),
    )
    .await
    .result;
    if mode == Mode::Confirm
        && let Some(method) = barrier.refused()
    {
        return Outcome::RunFailed(format!(
            "confirm is read-only. {method} was refused before sending."
        ));
    }
    if reply.is_error == Some(true) {
        return Outcome::RunFailed(
            "the Playwright run stopped before reporting its outcome".into(),
        );
    }
    let value = reply.structured_content.unwrap_or_default();
    let outcome = outcome::parse(&value["value"]);
    if matches!(mode, Mode::Verify | Mode::Triage)
        && matches!(outcome, Outcome::VerifiedToCommit { .. })
        && barrier.refused() != Some("locator.click")
    {
        return Outcome::RunFailed(
            "no write was refused through commit() at the commit step".into(),
        );
    }
    outcome
}
