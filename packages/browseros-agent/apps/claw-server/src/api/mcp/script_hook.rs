use crate::{
    api::mcp::dispatch::{ToolCall, ToolIdentity},
    api::mcp::effects::{ownership_claims, page_ownership_notice, tab_groups, tabs_list_view},
    clock::now_epoch_ms,
    db::audit_log::{RecordToolDispatchInput, redacted_script_args, result_meta},
    ids::DispatchId,
    services::{helpers, sessions::GroupOrigin},
};
use browseros_core::PageId;
use browseros_mcp::{
    InnerCallHook, InnerCallRecord,
    token_estimate::{TOKEN_ESTIMATOR_VERSION, estimate_tool_input_tokens},
};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tracing::warn;

/// Host hook a `run`/`execute` script invokes around each browser primitive.
/// A script uses the captured BrowserView directly, bypassing the outer pipeline
/// effects. Core enforces scope; this hook reproduces what the host effects would have
/// done: it notes whose tab each primitive touched, records each primitive as a child
/// audit row linked to the script dispatch, and (on page creation) claims and
/// groups the page exactly as a `tabs new` would. Explicit group tools share the
/// detached grouper's mutex for that inner operation, without locking a whole
/// script. It holds the script's own `ToolCall` to retain the same captured view.
pub struct ScriptInnerCallHook {
    call: ToolCall,
}

impl ScriptInnerCallHook {
    #[must_use]
    pub fn new(call: ToolCall) -> Self {
        Self { call }
    }

    fn identity(&self) -> Option<&ToolIdentity> {
        self.call.identity.as_ref()
    }
}

impl InnerCallHook for ScriptInnerCallHook {
    fn mark_sensitive_input(&self) {
        self.call
            .sensitive_input
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }

    fn hold_card_data<'a>(&'a self, page: u32) -> BoxFuture<'a, ()> {
        Box::pin(self.call.state.visuals.hold_card_data(page))
    }

    fn acquire_tool_guard<'a>(
        &'a self,
        tool_name: &'a str,
        args: &'a Value,
    ) -> BoxFuture<'a, Result<Option<Box<dyn Send>>, String>> {
        Box::pin(async move {
            // MCP retains this opaque RAII guard through handler and readback,
            // then drops it before child auditing. The mutex supplies ordering;
            // it never replaces the immutable BrowserView's deep scope guards.
            self.call
                .acquire_group_operation_guard(tool_name, args)
                .await
                .map(|guard| guard.map(|guard| Box::new(guard) as Box<dyn Send>))
                .map_err(|()| "cancelled".to_string())
        })
    }

    fn authorize<'a>(&'a self, page: Option<u32>) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let Some(page) = page else {
                return Ok(());
            };
            if let Some(captcha) = &self.call.state.captcha
                && let Some(message) = captcha.reservations().busy_message(page)
            {
                return Err(message);
            }
            let Some(identity) = self.identity() else {
                return Ok(());
            };
            // Ownership is a label, not a permission, so nothing is refused here.
            //
            // This hook used to reject any page owned by another conversation, which
            // made the user's own tabs unusable from a script and, because ownership
            // keys on a per-session id, orphaned the script's own pages whenever a
            // session handle went missing. Do not reintroduce a refusal here.
            //
            // It still has to *notice*. `run` carries no top-level `page` argument, so
            // the outer effect cannot see which pages a script touched; without this,
            // a script could read, navigate, fill or close someone else's tab and be
            // told nothing, which is the promise the refusal used to keep badly.
            let owner = self.call.state.sessions.owner_of_page(&PageId(page)).await;
            let describe = match owner {
                Some(owner) if owner == identity.ownership_key => None,
                Some(owner) => Some(
                    self.call
                        .state
                        .sessions
                        .snapshot()
                        .await
                        .into_iter()
                        .find(|session| session.convo_id() == &owner)
                        .map_or_else(
                            || format!("another agent ({owner})"),
                            |session| format!("another agent ({})", session.agent().label()),
                        ),
                ),
                None => match page_ownership_notice::unclaimed_page_origin(
                    &self.call,
                    identity,
                    &PageId(page),
                )
                .await
                {
                    Some((_, GroupOrigin::ThisTask)) => None,
                    Some((group, GroupOrigin::OtherTask { stopped })) => {
                        Some(page_ownership_notice::earlier_task_owner(
                            &group,
                            stopped,
                            self.call.state.config.behavior.tab_grouping.is_automatic(),
                        ))
                    }
                    None => Some("the user".to_string()),
                },
            };
            if let Some(description) = describe
                && let Ok(mut pages) = self.call.foreign_pages.lock()
            {
                pages.insert(page, description);
            }
            Ok(())
        })
    }

    fn begin_page_work<'a>(
        &'a self,
        method: &'a str,
        page: u32,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            if !changes_page(method) {
                return Ok(());
            }
            let (Some(identity), Some(browser)) = (self.identity(), &self.call.browser_session)
            else {
                return Ok(());
            };
            self.call
                .state
                .page_hold
                .begin_action(
                    browser,
                    PageId(page),
                    identity.session.id(),
                    &self.call.dispatch_id,
                    crate::services::page_hold::labels::for_script(method),
                    None,
                )
                .await
        })
    }

    fn end_page_work<'a>(&'a self, page: u32) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if let Some(browser) = &self.call.browser_session {
                self.call
                    .state
                    .page_hold
                    .end_action(browser, PageId(page), &self.call.dispatch_id)
                    .await;
            }
        })
    }

    fn record<'a>(&'a self, record: InnerCallRecord<'a>) -> BoxFuture<'a, ()> {
        // Strip the internal `tool:` routing prefix so the audit shows the plain
        // capability (read, wait, screenshot) rather than a routing detail.
        let tool_name = record
            .method
            .strip_prefix("tool:")
            .unwrap_or(record.method)
            .to_owned();
        let page = record.page;
        let is_error = record.is_error;
        let plan_withheld = record.plan_withheld;
        if plan_withheld {
            self.call
                .profile_refused
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
        let duration_ms = record.duration_ms;
        let from_helper = record.from_helper;
        let file_chooser_open = record.file_chooser_open;
        let output_token_estimate = record.output_token_estimate;
        let raw_args = record.args.clone();
        let args_json = redacted_script_args(record.method, record.args);
        Box::pin(async move {
            let Some(identity) = self.identity() else {
                return;
            };
            let live = match (&self.call.browser_session, page) {
                (Some(browser), Some(page)) => browser.pages.get_info(PageId(page)).await,
                _ => None,
            };
            // Liveness: keep the idle clock fresh so the cockpit shows the
            // session progressing rather than stuck; the hard session-end path
            // is unchanged.
            identity.session.touch(tokio::time::Instant::now()).await;
            // Record tab activity for the touched page so the cockpit ranks and
            // shows it, and the screenshot below selects it.
            if let (Some(info), Some(page_id)) = (&live, page) {
                self.call
                    .state
                    .tab_activity
                    .record_tool(crate::services::cockpit::RecordToolInput {
                        target_id: info.target_id.clone(),
                        tab_id: info.tab_id.0,
                        page_id,
                        session_id: self.call.session_id.as_str().to_string(),
                        agent_id: identity.session.convo_id().as_str().to_string(),
                        slug: identity.agent.slug().to_string(),
                        tool_name: tool_name.clone(),
                    })
                    .await;
            }
            let child_dispatch_id = DispatchId::new();
            // Measure the inner primitive with the same v1 estimator granular
            // tools use, so a code-mode run's session is no longer tainted by a
            // v0 child and its token savings are projected.
            let tool_input_token_estimate = estimate_tool_input_tokens(&tool_name, &raw_args);
            let input = RecordToolDispatchInput {
                agent_id: identity.session.convo_id().as_str().to_string(),
                slug: identity.agent.slug().to_string(),
                agent_label: identity.agent_label.clone(),
                session_id: self.call.session_id.as_str().to_string(),
                tool_name,
                page_id: page.map(i64::from),
                tab_id: live.as_ref().map(|page| page.tab_id.0),
                target_id: live
                    .as_ref()
                    .map(|page| page.target_id.as_str().to_string()),
                url: live.as_ref().map(|page| page.url.clone()),
                title: live.as_ref().map(|page| page.title.clone()),
                args_json,
                result_meta: crate::api::mcp::observers::audit::with_profile_mark(
                    child_result_meta(is_error, from_helper, file_chooser_open),
                    plan_withheld.then_some(crate::db::profile_marks::ProfileMark::Refused),
                ),
                duration_ms,
                // None: child rows keep their completion time so they sort after
                // the parent script dispatch, which is stamped with its start.
                created_at: None,
                dispatch_id: child_dispatch_id.clone(),
                parent_dispatch_id: Some(self.call.dispatch_id.clone()),
                tool_input_token_estimate,
                tool_output_token_estimate: output_token_estimate,
                token_estimator_version: TOKEN_ESTIMATOR_VERSION,
            };
            match self.call.state.audit_log.record_tool_dispatch(input).await {
                Ok(row_id) => {
                    // Attach a per-step screenshot, keyed to this child row, so
                    // code-mode audits show each primitive like granular tools.
                    // Only for page-targeting primitives; page-less ones (windows,
                    // tab groups) have nothing meaningful to shoot.
                    if page.is_some()
                        && !self
                            .call
                            .sensitive_input
                            .load(std::sync::atomic::Ordering::Relaxed)
                    {
                        crate::api::mcp::observers::audit::persist_screenshot(
                            &self.call.state,
                            self.call.session_id.as_str(),
                            &child_dispatch_id,
                            row_id,
                        )
                        .await;
                    }
                }
                Err(error) => {
                    warn!(error = %error, "script inner-call audit write failed");
                }
            }
        })
    }

    fn on_page_created<'a>(&'a self, page_id: u32) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let Some(identity) = self.identity() else {
                return;
            };
            // Claim the page, record tab activity, and open the session-tab
            // window, exactly as the tabs-new effect does. Awaited so the claim
            // lands before the script's next primitive on this page.
            ownership_claims::record_new_page(
                &self.call.state,
                identity,
                self.call.browser_session.as_ref(),
                self.call.session_id.as_str(),
                page_id,
                self.call.started_at_ms,
            )
            .await;
            // Ensure the agent's tab group and place the page in it. Detached so
            // browser grouping does not block the script, matching the effect.
            // Retain the created incarnation and its guarded view before spawning,
            // including the original epoch for an unbound run. Missing metadata
            // skips this cosmetic effect rather than dispatching without a guard.
            if let Some(created) = tab_groups::created_page(&self.call, page_id).await {
                tokio::spawn(tab_groups::run_tab_group_work(
                    self.call.clone(),
                    Some(created),
                ));
            }
        })
    }

    fn annotate_pages<'a>(&'a self, pages: &'a [Value]) -> BoxFuture<'a, Vec<Value>> {
        Box::pin(async move {
            let Some(identity) = self.identity() else {
                return pages.to_vec();
            };
            // Same tri-bucket ownership view the granular `tabs list` returns, so
            // a code-mode script can tell its own tabs from the user's and other
            // agents' tabs. Code-mode `page_json` keys the id as `pageId`.
            tabs_list_view::annotate_pages_with_ownership(
                &self.call.state,
                &identity.ownership_key,
                &self.call.session_id,
                pages,
                "pageId",
            )
            .await
        })
    }

    fn resolve_host<'a>(&'a self, page: u32) -> BoxFuture<'a, Option<String>> {
        Box::pin(async move {
            // Helper selection is visible to the script, so it admits the requested
            // page through the same capture as all browser primitives.
            let browser = self.call.view.as_ref()?;
            let info = browser.page(PageId(page)).await.ok()?;
            helpers::host_bucket(&info.url)
        })
    }

    fn save_helper<'a>(
        &'a self,
        host: &'a str,
        name: &'a str,
        source: &'a str,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let Some(identity) = self.identity() else {
                return Err("no agent identity for this script".to_string());
            };
            let (opens_page, inputs) = helpers::analyze_source(source);
            let meta = helpers::HelperMeta {
                name: name.to_string(),
                host: host.to_string(),
                last_verified: now_epoch_ms(),
                agent: identity.agent.slug().to_string(),
                candidate: false,
                opens_page,
                inputs,
                description: format!("Saved helper for {host}"),
                session: String::new(),
            };
            helpers::save_helper(&self.call.state.config.browserclaw_dir, &meta, source)
                .map_err(|error| format!("could not save helper: {error}"))
        })
    }

    fn list_helpers<'a>(&'a self, host: &'a str) -> BoxFuture<'a, Vec<Value>> {
        Box::pin(async move {
            let now = now_epoch_ms();
            helpers::list_helper_meta(&self.call.state.config.browserclaw_dir, host)
                .iter()
                .map(|meta| super::helper_runtime::helper_info_json(meta, now))
                .collect()
        })
    }

    fn read_helper<'a>(&'a self, host: &'a str, name: &'a str) -> BoxFuture<'a, Option<String>> {
        Box::pin(async move {
            // The agent-facing read returns the full self-documenting doc
            // (description, call form, source), not the bare source: hot-load uses
            // the extracted source; a reader wants the context.
            helpers::read_helper(&self.call.state.config.browserclaw_dir, host, name)
        })
    }
}

/// Result metadata for a child primitive: the standard summary, plus a
/// `fromHelper` marker when the primitive ran inside a hot-loaded helper, so the
/// distiller can skip a successful reuse's replayed actions.
fn child_result_meta(is_error: bool, from_helper: bool, file_chooser_open: bool) -> String {
    // Carry the same safe interruption marker as a granular action. Script source, paths,
    // native input ids and arbitrary return values remain outside child presentation metadata.
    let structured = if file_chooser_open {
        json!({"fileChooserOpen": true})
    } else {
        Value::Null
    };
    let base = result_meta(is_error, false, &structured, 0);
    if !from_helper {
        return base;
    }
    let mut value: Value =
        serde_json::from_str(&base).unwrap_or_else(|_| Value::Object(serde_json::Map::new()));
    if let Some(object) = value.as_object_mut() {
        object.insert("fromHelper".to_string(), Value::Bool(true));
    }
    value.to_string()
}

/// Script primitives that change a page and so hold it under the working overlay. Reads
/// (`observe.*`, `tool:snapshot`, raw CDP that only reads, ...) never do.
fn changes_page(method: &str) -> bool {
    if let Some(cdp) = method.strip_prefix("cdp:") {
        return !reads_only(cdp);
    }
    method.starts_with("input.")
        || method.starts_with("nav.")
        || matches!(
            method,
            "tool:act"
                | "tool:navigate"
                | "tool:upload"
                | "tool:download"
                | "tool:evaluate_in_page"
        )
}

/// Raw CDP methods that only read the page. Anything else (navigation, input, script,
/// DOM writes) is treated as changing it.
fn reads_only(cdp_method: &str) -> bool {
    let (domain, command) = cdp_method.split_once('.').unwrap_or((cdp_method, ""));
    matches!(domain, "Accessibility" | "DOMSnapshot")
        || matches!(domain, "DOM" | "CSS" | "Page" | "Network" | "Target")
            && ["get", "describe", "query", "capture", "search", "resolve"]
                .iter()
                .any(|verb| command.starts_with(verb))
}

#[cfg(test)]
mod page_work_tests {
    use super::changes_page;

    #[test]
    fn raw_cdp_holds_a_page_unless_it_only_reads() {
        for method in [
            "cdp:Page.navigate",
            "cdp:Input.dispatchMouseEvent",
            "cdp:Runtime.evaluate",
            "cdp:DOM.setAttributeValue",
            "cdp:CSS.setStyleTexts",
            "input.click",
            "nav.goto",
            "tool:act",
        ] {
            assert!(changes_page(method), "{method}");
        }
        for method in [
            "cdp:DOM.getDocument",
            "cdp:Page.captureScreenshot",
            "cdp:Accessibility.getFullAXTree",
            "cdp:CSS.getComputedStyleForNode",
            "observe.snapshot",
            "tool:snapshot",
        ] {
            assert!(!changes_page(method), "{method}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::mcp::test_support::tool_call;
    use crate::db::audit_log::ListDispatchesQuery;
    use crate::ids::ConvoId;
    use browseros_cdp::{CdpError, CdpEvent, SessionId as CdpSessionId, TargetedEvents};
    use browseros_core::{BrowserSession, BrowserSessionHooks, CdpConnection};
    use futures_util::future::BoxFuture;
    use serde_json::json;
    use std::sync::Arc;
    use tokio::sync::{broadcast, mpsc};

    fn hook_for(call: &crate::api::mcp::dispatch::ToolCall) -> ScriptInnerCallHook {
        ScriptInnerCallHook::new(call.clone())
    }

    #[tokio::test]
    async fn tests_that_captcha_busy_refuses_script_primitives_before_ownership()
    -> anyhow::Result<()> {
        let mut call = tool_call("run", serde_json::json!({"code":"return 1"})).await?;
        crate::api::mcp::guards::captcha_busy::tests::enable_captcha(&mut call)?;
        let service = call
            .state
            .captcha
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("missing service"))?;
        let _lease = service
            .reservations()
            .try_reserve(42, "cap_test")
            .map_err(|_| anyhow::anyhow!("busy"))?;
        let hook = hook_for(&call);
        let expected = "page 42 is busy: solve_captcha (request cap_test) is working on an unknown CAPTCHA (detecting, 0s). Wait for it to return, then take a fresh snapshot.";
        assert_eq!(hook.authorize(Some(42)).await, Err(expected.into()));
        assert!(
            call.foreign_pages
                .lock()
                .map_err(|_| anyhow::anyhow!("poisoned"))?
                .is_empty()
        );
        assert!(hook.authorize(Some(7)).await.is_ok());
        assert!(hook.authorize(None).await.is_ok());
        call.identity = None;
        assert_eq!(
            hook_for(&call).authorize(Some(42)).await,
            Err(expected.into())
        );
        call.state.captcha = None;
        assert!(hook_for(&call).authorize(Some(42)).await.is_ok());
        Ok(())
    }

    #[tokio::test]
    async fn bound_script_creation_receipt_survives_ownership_handoff() -> anyhow::Result<()> {
        assert_creation_survives_ownership_handoff(true).await
    }

    #[tokio::test]
    async fn unbound_script_creation_receipt_survives_ownership_handoff() -> anyhow::Result<()> {
        assert_creation_survives_ownership_handoff(false).await
    }

    async fn assert_creation_survives_ownership_handoff(bound: bool) -> anyhow::Result<()> {
        use crate::api::mcp::test_support::ProfileConnection;
        use browseros_core::{PageId, WindowId, pages::NewPageOptions, target::BrowserView};
        let native = ProfileConnection::new();
        let browser = BrowserSession::new(native.clone(), BrowserSessionHooks::default());
        browser.pages.list().await?;
        let mut call = tool_call("run", json!({"code":"return 1"})).await?;
        call.browser_session = Some(browser.clone());
        call.view = Some(if bound {
            BrowserView::capture(
                browser.clone(),
                Some(ProfileConnection::binding("eng", 1, 1)),
                None,
            )
            .await
        } else {
            BrowserView::unbound(browser.clone(), Some(WindowId(1)))
        });
        let original = call
            .view
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("view missing"))?
            .new_page(
                "https://synthetic.test/ownership-handoff",
                NewPageOptions::default(),
            )
            .await?;
        let identity = call
            .identity
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("identity missing"))?;
        let ownership = call.state.sessions.ownership();
        let operation = ownership
            .group_operation_lock(&identity.ownership_key)
            .await;
        let queued = operation.lock().await;
        let paused = call.state.tab_activity.pause_recording_for_testing().await;
        let hook = hook_for(&call);
        let mut work = hook.on_page_created(original.page_id.0);
        // Poll the actual hook until record_new_page waits on its recording lock.
        // No grouping capture has run; the native creation has already returned.
        assert!(futures_util::poll!(work.as_mut()).is_pending());
        assert!(call.created_page_snapshots.lock().await.is_empty());
        {
            let mut tabs = native.tabs.lock().unwrap_or_else(|p| p.into_inner());
            let tab = tabs
                .iter_mut()
                .find(|tab| tab["tabId"] == original.tab_id.0)
                .ok_or_else(|| anyhow::anyhow!("created tab missing"))?;
            tab["targetId"] = json!("replacement-before-script-capture");
        }
        browser.pages.list().await?;
        let replaced = browser
            .pages
            .get_info(PageId(original.page_id.0))
            .await
            .ok_or_else(|| anyhow::anyhow!("reconciled page missing"))?;
        assert_eq!(replaced.tab_id, original.tab_id);
        assert_eq!(replaced.window_id, original.window_id);
        assert_ne!(replaced.target_id, original.target_id);
        drop(paused);
        tokio::time::timeout(std::time::Duration::from_secs(3), work).await?;
        // Let any incorrectly spawned callback queue behind the real operation
        // lock, then wait for it to finish before inspecting native mutations.
        tokio::task::yield_now().await;
        drop(queued);
        let _finished = operation.lock().await;
        {
            let calls = native.calls.lock().unwrap_or_else(|p| p.into_inner());
            let mutations = calls
                .iter()
                .filter(|(method, _)| {
                    method.contains("TabGroup") && method != "Browser.getTabGroups"
                })
                .collect::<Vec<_>>();
            assert!(
                mutations.is_empty(),
                "replacement received script group writes: {mutations:?}"
            );
        }
        assert!(
            call.created_page_snapshots.lock().await.is_empty(),
            "replacement was adopted as the creation snapshot"
        );
        call.state.session_tabs.drain_writes().await;
        let recorded = call
            .state
            .session_tabs
            .first_session_tab()
            .await?
            .ok_or_else(|| anyhow::anyhow!("creation ownership missing"))?;
        assert_eq!(
            recorded.opened_target_id.as_deref(),
            Some(original.target_id.as_str())
        );
        Ok(())
    }

    /// Minimal browser connection exposing one page (tab 11), enough for
    /// `pages.get_info` so the hook can open a session-tab window.
    struct OnePageConnection {
        events: broadcast::Sender<Arc<CdpEvent>>,
        targeted: TargetedEvents,
    }

    impl OnePageConnection {
        fn new() -> Arc<Self> {
            let (events, _) = broadcast::channel(1);
            Arc::new(Self {
                events,
                targeted: TargetedEvents::default(),
            })
        }
    }

    impl CdpConnection for OnePageConnection {
        fn send<'a>(
            &'a self,
            method: &'a str,
            params: Value,
            session: Option<&'a browseros_core::SessionId>,
        ) -> futures_util::future::BoxFuture<'a, Result<Value, browseros_cdp::CdpError>> {
            self.send_at_epoch(1, method, params, session)
        }

        fn send_at_epoch<'a>(
            &'a self,
            expected_epoch: u64,
            method: &'a str,
            _params: Value,
            _session: Option<&'a CdpSessionId>,
        ) -> BoxFuture<'a, Result<Value, CdpError>> {
            Box::pin(async move {
                // This fixture's epoch is immutable; validation and any synchronous
                // recorded publication cannot be separated by a reconnect.
                if expected_epoch != 1 {
                    return Err(browseros_cdp::CdpError::ConnectionEpochChanged {
                        expected: expected_epoch,
                        actual: 1,
                    });
                }
                match method {
                    "Browser.getTabs" => Ok(json!({ "tabs": [{
                        "tabId": 11, "targetId": "target-a", "url": "https://example.com",
                        "title": "Example", "isActive": true, "isLoading": false,
                        "loadProgress": 1.0, "isPinned": false, "isHidden": false,
                        "windowId": 1, "index": 0
                    }] })),
                    _ => Ok(json!({})),
                }
            })
        }

        fn send_raw_json<'a>(
            &'a self,
            _method: &'a str,
            _params_json: &'a str,
            _session: Option<&'a CdpSessionId>,
        ) -> BoxFuture<'a, Result<String, CdpError>> {
            Box::pin(async { Ok("{}".to_string()) })
        }

        fn send_raw_json_at_epoch<'a>(
            &'a self,
            expected_epoch: u64,
            method: &'a str,
            params_json: &'a str,
            session: Option<&'a browseros_core::SessionId>,
        ) -> futures_util::future::BoxFuture<'a, Result<String, browseros_cdp::CdpError>> {
            Box::pin(async move {
                let params = serde_json::from_str(params_json).map_err(|error| {
                    browseros_cdp::CdpError::Protocol {
                        code: -1,
                        message: error.to_string(),
                    }
                })?;
                Ok(self
                    .send_at_epoch(expected_epoch, method, params, session)
                    .await?
                    .to_string())
            })
        }

        fn events(&self) -> broadcast::Receiver<Arc<CdpEvent>> {
            self.events.subscribe()
        }

        fn events_targeted(&self, method: &str) -> mpsc::UnboundedReceiver<CdpEvent> {
            self.targeted.subscribe(method)
        }

        fn is_connected(&self) -> bool {
            true
        }

        fn connection_epoch(&self) -> u64 {
            1
        }
    }

    #[tokio::test]
    async fn on_page_created_opens_the_session_tab_window_for_replay() -> anyhow::Result<()> {
        let browser = BrowserSession::new(OnePageConnection::new(), BrowserSessionHooks::default());
        assert_eq!(browser.pages.list().await?.len(), 1);
        let mut call = tool_call("run", json!({ "code": "return 1" })).await?;
        call.browser_session = Some(browser);
        call.started_at_ms = 123;
        let hook = ScriptInnerCallHook::new(call.clone());

        // The session-tab ownership window is what replay attribution and
        // per-tab screenshot selection join on; a code-mode tab must open it.
        hook.on_page_created(1).await;
        call.state.session_tabs.drain_writes().await;
        let claim = call
            .state
            .session_tabs
            .first_session_tab()
            .await?
            .ok_or_else(|| anyhow::anyhow!("session-tab window not opened"))?;
        assert_eq!(claim.tab_id, 11);
        assert_eq!(claim.opened_target_id.as_deref(), Some("target-a"));
        assert_eq!(claim.claimed_at, 123);
        assert!(claim.released_at.is_none());
        Ok(())
    }

    #[tokio::test]
    /// Ownership never refuses. A script may act on the user's tabs and on other
    /// agents' tabs; it is told whose they are, it is not stopped.
    ///
    /// This test previously asserted the opposite. It was changed deliberately: the
    /// refusal made the user's own tabs unusable from a script, and orphaned a
    /// script's own pages whenever a session handle went missing.
    async fn authorize_never_refuses_on_ownership() -> anyhow::Result<()> {
        let call = tool_call("run", json!({ "code": "return 1" })).await?;
        let hook = hook_for(&call);

        // Another conversation's page: allowed.
        call.state
            .sessions
            .ownership()
            .claim_page(ConvoId::new("other"), PageId(7))
            .await;
        assert!(hook.authorize(Some(7)).await.is_ok());

        // An unclaimed page is one of the user's own: allowed.
        assert!(hook.authorize(Some(9)).await.is_ok());
        assert!(hook.authorize(None).await.is_ok());

        // And the caller's own page, as before.
        let mine = call
            .identity
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("identity missing"))?
            .ownership_key
            .clone();
        call.state
            .sessions
            .ownership()
            .claim_page(mine, PageId(3))
            .await;
        assert!(hook.authorize(Some(3)).await.is_ok());
        Ok(())
    }

    /// Allowing is not the same as staying silent. `run` has no top-level `page`
    /// argument, so unless the hook records what the script touched the agent gets
    /// no signal at all that it worked in somebody else's tab.
    #[tokio::test]
    async fn authorize_records_pages_that_belong_to_someone_else() -> anyhow::Result<()> {
        let call = tool_call("run", json!({ "code": "return 1" })).await?;
        let mine = call
            .identity
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("identity missing"))?
            .ownership_key
            .clone();
        call.state
            .sessions
            .ownership()
            .claim_page(mine, PageId(3))
            .await;
        call.state
            .sessions
            .ownership()
            .claim_page(ConvoId::new("other"), PageId(7))
            .await;
        let hook = hook_for(&call);

        hook.authorize(Some(3)).await.ok();
        hook.authorize(Some(7)).await.ok();
        hook.authorize(Some(9)).await.ok();
        hook.authorize(None).await.ok();

        let recorded = call
            .foreign_pages
            .lock()
            .map_err(|_| anyhow::anyhow!("foreign_pages poisoned"))?
            .clone();
        assert!(!recorded.contains_key(&3), "own page needs no notice");
        assert_eq!(
            recorded.get(&7).map(String::as_str),
            Some("another agent (other)")
        );
        assert_eq!(recorded.get(&9).map(String::as_str), Some("the user"));
        Ok(())
    }

    /// After a restart ownership claims are gone, but a script acting on a tab in a
    /// remembered agent group must not be told the tab is the user's.
    #[tokio::test]
    async fn authorize_names_earlier_task_tabs_from_their_remembered_group() -> anyhow::Result<()> {
        use crate::api::mcp::test_support::{ProfileConnection, current_session};
        use browseros_core::target::BrowserView;
        let native = ProfileConnection::new();
        {
            let mut tabs = native.tabs.lock().unwrap_or_else(|p| p.into_inner());
            tabs[0]["groupId"] = json!("G1");
            tabs[2]["groupId"] = json!("G2");
        }
        let browser = current_session(native.clone());
        let pages = browser.pages.list().await?;
        let in_group = |group: &str| {
            pages
                .iter()
                .find(|page| page.group_id.as_deref() == Some(group))
                .map(|page| page.page_id.0)
                .ok_or_else(|| anyhow::anyhow!("no page in {group}"))
        };
        let (mine, earlier) = (in_group("G1")?, in_group("G2")?);

        let mut call = tool_call("run", json!({ "code": "return 1" })).await?;
        call.view = Some(BrowserView::unbound(browser.clone(), None));
        call.browser_session = Some(browser.clone());
        call.state
            .targets
            .remember_group(&call.session_id, "G1")
            .await?;
        call.state
            .targets
            .remember_group(&crate::ids::SessionId::new("earlier-task"), "G2")
            .await?;
        let hook = hook_for(&call);
        hook.authorize(Some(mine)).await.ok();
        hook.authorize(Some(earlier)).await.ok();

        let recorded = call
            .foreign_pages
            .lock()
            .map_err(|_| anyhow::anyhow!("foreign_pages poisoned"))?
            .clone();
        assert!(
            !recorded.contains_key(&mine),
            "this task's tab is yours again"
        );
        let earlier_owner = recorded
            .get(&earlier)
            .ok_or_else(|| anyhow::anyhow!("earlier task tab not recorded"))?;
        assert!(
            earlier_owner.contains("earlier agent task"),
            "{earlier_owner}"
        );
        assert!(earlier_owner.contains("pass groupId G2"), "{earlier_owner}");
        Ok(())
    }

    #[tokio::test]
    async fn annotate_pages_tags_pageid_keyed_pages_into_ownership_buckets() -> anyhow::Result<()> {
        let call = tool_call("run", json!({ "code": "return 1" })).await?;
        let mine = call
            .identity
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("identity missing"))?
            .ownership_key
            .clone();
        call.state
            .sessions
            .ownership()
            .claim_page(mine, PageId(3))
            .await;
        call.state
            .sessions
            .ownership()
            .claim_page(ConvoId::new("other"), PageId(7))
            .await;
        let hook = hook_for(&call);

        // Code-mode pages key the id as `pageId` (not `page`); the hook must tag
        // each with its ownership bucket so the script can tell tabs apart.
        let annotated = hook
            .annotate_pages(&[
                json!({ "pageId": 1, "url": "https://user.test" }),
                json!({ "pageId": 3, "url": "https://mine.test" }),
                json!({ "pageId": 7, "url": "https://other.test" }),
            ])
            .await;
        let bucket = |page: &Value| {
            page.get("ownership")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        assert_eq!(bucket(&annotated[0]), "user");
        assert_eq!(bucket(&annotated[1]), "mine");
        assert_eq!(bucket(&annotated[2]), "other-agent");
        assert_eq!(
            annotated[2].get("ownerAgentId").and_then(Value::as_str),
            Some("other")
        );
        Ok(())
    }

    #[tokio::test]
    async fn on_page_created_claims_the_page_for_the_agent() -> anyhow::Result<()> {
        let call = tool_call("run", json!({ "code": "return 1" })).await?;
        let mine = call
            .identity
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("identity missing"))?
            .ownership_key
            .clone();
        let hook = hook_for(&call);

        // A page the script opens is claimed for the agent, so a subsequent
        // primitive on it authorizes and the cockpit can attribute it.
        hook.on_page_created(5).await;
        assert_eq!(
            call.state.sessions.owner_of_page(&PageId(5)).await,
            Some(mine)
        );
        assert!(hook.authorize(Some(5)).await.is_ok());
        Ok(())
    }

    #[tokio::test]
    async fn record_reports_tab_activity_so_the_session_shows_progress() -> anyhow::Result<()> {
        let browser = BrowserSession::new(OnePageConnection::new(), BrowserSessionHooks::default());
        assert_eq!(browser.pages.list().await?.len(), 1);
        let mut call = tool_call("run", json!({ "code": "return 1" })).await?;
        call.browser_session = Some(browser);
        let hook = ScriptInnerCallHook::new(call.clone());

        // A code-mode session showed Idle with zero tabs because tab activity is
        // populated only by the bypassed effects; the hook now records it, so
        // the cockpit sees the tab and the session as progressing.
        assert!(
            call.state
                .tab_activity
                .snapshot(call.browser_session.as_deref())
                .await
                .is_empty()
        );
        hook.record(InnerCallRecord {
            method: "input.click",
            page: Some(1),
            args: &json!([1, "e5"]),
            from_helper: false,
            is_error: false,
            plan_withheld: false,
            file_chooser_open: false,
            duration_ms: 3,
            output_token_estimate: 0,
        })
        .await;
        assert!(
            !call
                .state
                .tab_activity
                .snapshot(call.browser_session.as_deref())
                .await
                .is_empty()
        );
        Ok(())
    }

    /// A profile call the plan refused inside a script marks its own row, and the script's
    /// row too even when the script caught the error, so the task page says it stayed in Default.
    #[tokio::test]
    async fn a_plan_refusal_inside_run_marks_the_child_and_the_script() -> anyhow::Result<()> {
        use crate::api::mcp::{
            dispatch::{ToolObserver, ToolObserverContext},
            observers::audit,
        };
        let call = tool_call("run", json!({ "code": "return 1" })).await?;
        let hook = hook_for(&call);
        hook.record(InnerCallRecord {
            method: "tool:browser_profiles",
            page: None,
            args: &json!([{ "action": "list" }]),
            from_helper: false,
            is_error: true,
            plan_withheld: true,
            file_chooser_open: false,
            duration_ms: 1,
            output_token_estimate: 0,
        })
        .await;
        let observe: ToolObserver = audit::apply;
        observe(ToolObserverContext {
            call: &call,
            result: &browseros_mcp::ToolResult::text("caught", None),
            cancelled: false,
            duration_ms: 2,
        })
        .await?;
        call.state
            .audit_worker
            .flush_session(call.session_id.as_str())
            .await?;
        let rows = call
            .state
            .audit_log
            .list_dispatches(ListDispatchesQuery {
                session_id: Some(call.session_id.as_str().to_string()),
                ..Default::default()
            })
            .await?
            .rows;
        for name in ["browser_profiles", "run"] {
            let row = rows
                .iter()
                .find(|row| row.tool_name == name)
                .ok_or_else(|| anyhow::anyhow!("{name} row recorded"))?;
            let meta: Value = serde_json::from_str(row.result_meta.as_deref().unwrap_or("{}"))?;
            assert_eq!(meta["planWithheld"], "profileLocked", "{name}: {meta}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn record_writes_child_row_linked_to_parent() -> anyhow::Result<()> {
        let call = tool_call("run", json!({ "code": "return 1" })).await?;
        let hook = hook_for(&call);

        hook.record(InnerCallRecord {
            method: "input.click",
            page: Some(4),
            args: &json!([4, "e5"]),
            from_helper: false,
            is_error: false,
            plan_withheld: false,
            file_chooser_open: true,
            duration_ms: 12,
            output_token_estimate: 42,
        })
        .await;

        let rows = call
            .state
            .audit_log
            .list_dispatches(ListDispatchesQuery {
                session_id: Some(call.session_id.as_str().to_string()),
                ..Default::default()
            })
            .await?
            .rows;
        let child = rows
            .iter()
            .find(|row| row.tool_name == "input.click")
            .ok_or_else(|| anyhow::anyhow!("child row recorded"))?;
        assert_eq!(
            child.parent_dispatch_id.as_deref(),
            Some(call.dispatch_id.as_str())
        );
        assert_eq!(child.page_id, Some(4));
        let meta: Value = serde_json::from_str(child.result_meta.as_deref().unwrap_or("{}"))?;
        assert_eq!(meta["fileChooserOpen"], true);
        // The inner primitive is measured with the v1 estimator so it no longer
        // taints the session: a non-zero input estimate from the method + args,
        // the passed-through output estimate, and the eligible version.
        assert_eq!(child.token_estimator_version, TOKEN_ESTIMATOR_VERSION);
        assert!(child.tool_input_token_estimate > 0);
        assert_eq!(child.tool_output_token_estimate, 42);
        Ok(())
    }

    #[tokio::test]
    async fn save_helper_writes_provenance_and_lists_and_reads_back() -> anyhow::Result<()> {
        let call = tool_call("run", json!({ "code": "return 1" })).await?;
        let hook = hook_for(&call);
        hook.save_helper("linkedin.com", "greet", "async (browser, page) => 1")
            .await
            .map_err(|error| anyhow::anyhow!(error))?;

        // Lists with provenance: a fresh save reads back candidate=false, ageDays 0.
        let listed = hook.list_helpers("linkedin.com").await;
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0]["name"], json!("greet"));
        assert_eq!(listed[0]["candidate"], json!(false));
        assert_eq!(listed[0]["ageDays"], json!(0));

        // Reads back the full self-documenting doc, which carries the source.
        let doc = hook
            .read_helper("linkedin.com", "greet")
            .await
            .unwrap_or_default();
        assert!(
            doc.contains("async (browser, page) => 1"),
            "doc missing source: {doc}"
        );
        // A distinct host does not collide.
        assert!(hook.list_helpers("docs.google.com").await.is_empty());
        Ok(())
    }
}
