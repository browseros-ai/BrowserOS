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
        neo::{GateError, RETRY_AFTER_MS, RunCall, RunStatus},
    },
};
use browseros_mcp::token_estimate::{
    TOKEN_ESTIMATOR_VERSION, estimate_tool_input_tokens, estimate_tool_output_tokens,
};
use rmcp::model::{CallToolResult, ContentBlock, JsonObject, MetaObject};
use serde_json::{Value, json};
use std::time::Instant;
use tokio_util::sync::CancellationToken;

const REQUEST_META_KEY: &str = "com.browseros.neo/requestId";
const STAGE_META_KEY: &str = "com.browseros.neo/stage";
const RETRY_AFTER_META_KEY: &str = "com.browseros.neo/retryAfterMs";

fn stamp_request_id(result: &mut CallToolResult, request_id: &str) {
    result
        .meta
        .get_or_insert_with(MetaObject::new)
        .insert(REQUEST_META_KEY.to_string(), json!(request_id));
}

fn cancelled_stage(request_cancel: Option<&CancellationToken>) -> &'static str {
    if request_cancel.is_some_and(CancellationToken::is_cancelled) {
        "request_cancelled"
    } else {
        "run_cancelled"
    }
}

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
    let mut run = execute(
        &service.page_actions(),
        started,
        args,
        &cancel,
        Some(&ct),
        dispatch_id.clone(),
        None,
    )
    .await;
    stamp_request_id(&mut run.result, dispatch_id.as_str());
    // Stop can still win during audit publication. The linked token forwards
    // request and takeover cancellation on separate tasks, so check the sources.
    let completed = started.session.finish_dispatch(&dispatch_id).await;
    if !completed && started.session.operator_stop_requested() {
        let mut stopped =
            CallToolResult::error(vec![ContentBlock::text("Operation cancelled by the User")]);
        stamp_request_id(&mut stopped, dispatch_id.as_str());
        return stopped;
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
    request_cancel: Option<&CancellationToken>,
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
    // Bound concurrency across every MCP connection: a run waits in a bounded queue
    // instead of piling onto the browser and hitting opaque gateway timeouts (#4029).
    let mut gate_failure: Option<GateError> = None;
    let _gate_permit = match state.run_gate.acquire(&cancel).await {
        Ok(permit) => Some(permit),
        Err(error) => {
            gate_failure = Some(error);
            None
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
    let mut outcome = if gate_failure.is_some() {
        None
    } else {
        tokio::select! {
            biased;
            () = cancel.cancelled() => None,
            outcome = async {
                window_note = before_run::ensure_window(state).await;
                state.neo.run_with_store(call, (!is_flow).then_some(&host.outputs), || {
                    source_sensitive || host.sensitive() || cancel.is_cancelled()
                }).await
            } => Some(outcome),
        }
    };
    let status = match (&outcome, &gate_failure) {
        (None, Some(GateError::QueueTimeout { .. })) => None,
        (None, _) => Some(RunStatus::Cancelled),
        (Some(Ok(outcome)), _) => Some(outcome.status),
        (Some(Err(_)), _) => None,
    };
    let stage: Option<(&'static str, Option<u64>)> = match &gate_failure {
        Some(GateError::QueueTimeout { retry_after_ms }) => {
            Some(("queue_timeout", Some(*retry_after_ms)))
        }
        Some(GateError::Cancelled) => Some((cancelled_stage(request_cancel), None)),
        None => match &outcome {
            None => Some((cancelled_stage(request_cancel), None)),
            Some(Ok(outcome)) => match outcome.status {
                RunStatus::Timeout => Some(("run_timeout", Some(RETRY_AFTER_MS))),
                RunStatus::Cancelled => Some((cancelled_stage(request_cancel), None)),
                RunStatus::Ok | RunStatus::Error => None,
            },
            Some(Err(_)) => Some(("engine_error", Some(RETRY_AFTER_MS))),
        },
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
    // Retain page facts only for authoring runs with known, non-sensitive source.
    // Replay can enter through a flow or a composed script.
    let page_facts = if is_flow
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
    let mut result = if let Some(failure) = &gate_failure {
        match failure {
            GateError::Cancelled => {
                CallToolResult::error(vec![ContentBlock::text("run was cancelled")])
            }
            GateError::QueueTimeout { .. } => {
                CallToolResult::error(vec![ContentBlock::text(format!(
                    "run queue exceeded {}ms while waiting for a concurrency slot; retry or reduce concurrent runs",
                    state.config.behavior.run_queue_timeout.as_millis()
                ))])
            }
        }
    } else {
        match outcome {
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
        }
    };
    let request_id = dispatch_id.as_str();
    stamp_request_id(&mut result, request_id);
    if let Some((stage_name, retry_after_ms)) = stage {
        let meta = result.meta.get_or_insert_with(MetaObject::new);
        meta.insert(STAGE_META_KEY.to_string(), json!(stage_name));
        if let Some(ms) = retry_after_ms {
            meta.insert(RETRY_AFTER_META_KEY.to_string(), json!(ms));
        }
        let mut line = format!("[neo run error: stage={stage_name} requestId={request_id}");
        if let Some(ms) = retry_after_ms {
            line.push_str(&format!(" retryAfterMs={ms}"));
        }
        line.push(']');
        result.content.push(ContentBlock::text(line));
        result.is_error = Some(true);
    }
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
    let mut result_meta = json!({
        "isError": result.is_error.unwrap_or(false),
        "cancelled": cancelled,
        (SDK_RUN_ID_KEY): sdk_run_id,
        "taskName": if sensitive { None } else { task_name },
        "contentSummary": format!("{} block(s)", result.content.len()),
    });
    result_meta["requestId"] = json!(request_id);
    if let Some((stage_name, retry_after_ms)) = stage {
        result_meta["stage"] = json!(stage_name);
        if let Some(ms) = retry_after_ms {
            result_meta["retryAfterMs"] = json!(ms);
        }
    }
    if let Some(reason) = operations.iter().find_map(|op| op.script_failure) {
        result_meta["scriptFailure"] = json!(reason);
    }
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
        result_meta: result_meta.to_string(),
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
        event.run_source = local_run_source(&input);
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
        None,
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
