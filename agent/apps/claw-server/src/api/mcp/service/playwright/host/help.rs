//! Exercise help through the same host callbacks as a desktop script.
use super::*;
use crate::{
    api::mcp::{service::ClawMcpService, test_support::desktop_playwright_call},
    ids::SessionId,
    services::help::HelpOpenParams,
};

async fn handoff(
    service: &ClawMcpService,
    started: &StartedSession,
    name: &str,
    input: Value,
    tabs: &[TabId],
    cancel: CancellationToken,
) -> anyhow::Result<Value> {
    let method = methods::by_name(name).ok_or_else(|| anyhow::anyhow!("missing {name}"))?;
    RunHost::new(
        service.page_actions(),
        started,
        cancel,
        None,
        crate::clock::now_epoch_ms(),
    )
    .handoff(method, input, tabs, None, || Ok(()))
    .await
    .map_err(anyhow::Error::msg)
}

async fn await_help(service: &ClawMcpService, started: &StartedSession) -> anyhow::Result<Value> {
    handoff(
        service,
        started,
        "neo.awaitHelp",
        Value::Null,
        &[],
        CancellationToken::new(),
    )
    .await
}

#[tokio::test]
async fn human_help_translates_native_tab_ids_and_returns_them_after_resolution()
-> anyhow::Result<()> {
    use crate::api::mcp::test_support::{ProfileConnection, current_session};
    let call = desktop_playwright_call("run", json!({})).await?;
    let browser = current_session(ProfileConnection::new().with_default_profile());
    assert!(
        browser
            .pages
            .get_info_by_tab(browseros_core::TabId(104))
            .await
            .is_none()
    );
    call.state
        .browser
        .set_session_for_testing(browser.clone())
        .await;
    let service = ClawMcpService::new(call.state.clone());
    let started = service
        .ensure_session_started(SessionId::new("help-native-tab"))
        .await?;
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let result = handoff(
        &service,
        &started,
        "neo.requestHelp",
        json!({"reason":"Enter the code"}),
        &[TabId(104)],
        cancelled,
    )
    .await?;
    assert_eq!(result["status"], "waiting");
    let entry = call
        .state
        .help
        .get(started.session.id())
        .await
        .ok_or_else(|| anyhow::anyhow!("help entry missing"))?;
    assert_eq!(entry.browser_tab_id(), Some(104));
    assert_eq!(result["requestId"], entry.request_id());
    let page = browser
        .pages
        .get_info_by_tab(browseros_core::TabId(104))
        .await
        .ok_or_else(|| anyhow::anyhow!("tab was not discovered"))?;
    assert_ne!(i64::from(page.page_id.0), 104);
    assert!(call.state.help.resolve(started.session.id(), None).await);
    let body = await_help(&service, &started).await?;
    assert_eq!(body["status"], "resolved");
    assert_eq!(body["requestId"], entry.request_id());
    assert_eq!(entry.browser_tab_id(), Some(104));
    assert!(call.state.help.get(started.session.id()).await.is_none());
    Ok(())
}

/// The hand-back path end to end: an agent opens a request, a human resolves it
/// with a note from the cockpit, and the next wait call reports resolved with the
/// note and clears the entry so the agent resumes exactly once.
#[tokio::test]
async fn await_human_help_reports_the_hand_back_note_and_clears_it() -> anyhow::Result<()> {
    let call = desktop_playwright_call("tabs", json!({})).await?;
    let service = ClawMcpService::new(call.state.clone());
    let started = service
        .ensure_session_started(SessionId::new("mcp-help-resolved"))
        .await
        .map_err(|error| anyhow::anyhow!("{error:?}"))?;
    let session_id = started.session.id().clone();

    call.state
        .help
        .open(
            &session_id,
            HelpOpenParams {
                request_id: "help-test".to_string(),
                reason: "Enter the code".to_string(),
                details: None,
                resume_hint: None,
                kind: None,
                browser_tab_id: Some(5000000000),
                url: None,
                title: None,
            },
        )
        .await;
    assert!(
        call.state
            .help
            .resolve(&session_id, Some("2fa done".to_string()))
            .await
    );

    let structured = await_help(&service, &started).await?;
    assert_eq!(structured["requestId"], "help-test");
    assert_eq!(
        structured.get("status").and_then(Value::as_str),
        Some("resolved")
    );
    assert_eq!(
        structured.get("note").and_then(Value::as_str),
        Some("2fa done")
    );
    assert!(call.state.help.get(&session_id).await.is_none());
    Ok(())
}

#[tokio::test]
async fn session_end_releases_unattended_help_and_rejects_late_takeover() -> anyhow::Result<()> {
    let call = desktop_playwright_call("run", json!({})).await?;
    let service = ClawMcpService::new(call.state.clone());
    let started = service
        .ensure_session_started(SessionId::new("help-end"))
        .await?;
    let session = &started.session;
    let params = || HelpOpenParams {
        request_id: "help-end".to_string(),
        reason: "Sign in".to_string(),
        details: None,
        resume_hint: None,
        kind: None,
        browser_tab_id: Some(104),
        url: None,
        title: None,
    };
    let help = &call.state.help;
    assert!(
        help.open_live(session.id(), &session.child_token(), params())
            .await
            .is_some()
    );
    assert!(
        call.state
            .sessions
            .remove(session.id(), "closed", None)
            .await?
    );
    assert!(help.get(session.id()).await.is_none());
    assert!(
        help.open_live(session.id(), &session.child_token(), params())
            .await
            .is_none()
    );
    Ok(())
}

#[tokio::test]
async fn operator_stop_keeps_the_original_native_help_tab() -> anyhow::Result<()> {
    let call = desktop_playwright_call("run", json!({})).await?;
    let service = ClawMcpService::new(call.state.clone());
    let started = service
        .ensure_session_started(SessionId::new("help-stop-tab"))
        .await?;
    let entry = call
        .state
        .help
        .open(
            started.session.id(),
            HelpOpenParams {
                request_id: "help-stop-tab".to_string(),
                reason: "Enter the code".to_string(),
                details: None,
                resume_hint: None,
                kind: None,
                browser_tab_id: Some(5000000000),
                url: None,
                title: None,
            },
        )
        .await;
    let (result, ()) = tokio::join!(
        biased;
        await_help(&service, &started),
        async {
            started.session.request_operator_stop();
            started.session.stop_dispatches().await;
        }
    );
    assert_eq!(result?["status"], "cancelled");
    assert_eq!(entry.browser_tab_id(), Some(5000000000));
    assert!(call.state.help.get(started.session.id()).await.is_none());
    Ok(())
}
