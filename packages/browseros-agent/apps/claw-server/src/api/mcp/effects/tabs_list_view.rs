use crate::{
    api::mcp::dispatch::{ToolEffect, ToolEffectContext},
    services::sessions::GroupOrigin,
};
use browseros_core::PageId;
use browseros_mcp::ToolResult;
use futures_util::future::BoxFuture;
use rmcp::model::ContentBlock;
use serde_json::{Value, json};
use std::collections::HashMap;

/// Replaces successful tabs-list results with the caller's ownership view.
pub fn apply(context: ToolEffectContext<'_>) -> BoxFuture<'_, anyhow::Result<Option<ToolResult>>> {
    Box::pin(async move {
        if context.result.is_error || !context.call.flags.list_tabs {
            return Ok(None);
        }
        let Some(identity) = &context.call.identity else {
            return Ok(None);
        };
        let Some(Value::Object(structured)) = context.result.structured_content.as_ref() else {
            return Ok(None);
        };
        let Some(pages) = structured.get("pages").and_then(Value::as_array) else {
            return Ok(None);
        };
        let annotated = annotate_pages_with_ownership(
            &context.call.state,
            &identity.ownership_key,
            &context.call.session_id,
            pages,
            "page",
        )
        .await;
        Ok(Some(ToolResult {
            content: vec![ContentBlock::text(render_tabs(&annotated))],
            structured_content: Some(json!({ "pages": annotated })),
            is_error: false,
            audit_hints: None,
        }))
    })
}

/// Tags each page with its ownership bucket ("mine" / "user" / "other-agent"),
/// the owner's agent id (null for a tab left by an earlier task, which has no live
/// owner after a restart), and the owner's label. Shared by the `tabs list`
/// effect (`id_field = "page"`) and code-mode `browser.pages.list()`
/// (`id_field = "pageId"`), so both surfaces classify identically. Prunes
/// ownership claims for pages no longer live before annotating.
pub(crate) async fn annotate_pages_with_ownership(
    state: &crate::AppState,
    caller: &crate::ids::ConvoId,
    caller_session: &crate::ids::SessionId,
    pages: &[Value],
    id_field: &str,
) -> Vec<Value> {
    let ownership = state.sessions.ownership();
    if let Some(browser) = state.browser.session().await {
        reconcile_ownership(&browser, &ownership).await;
    }
    let labels = state
        .sessions
        .snapshot()
        .await
        .into_iter()
        .map(|session| {
            (
                session.convo_id().clone(),
                session.agent().label().to_string(),
            )
        })
        .collect::<HashMap<_, _>>();
    let mut annotated = Vec::with_capacity(pages.len());
    for page in pages {
        let Some(page_id) = page_id(page, id_field) else {
            annotated.push(annotate_page(page, None, caller, &labels));
            continue;
        };
        let page_id = PageId(page_id);
        let mut owner = ownership.owner_of_page(&page_id).await;
        let mut earlier_task = None;
        if owner.is_none()
            && let Some(group) = page.get("groupId").and_then(Value::as_str)
        {
            match state.targets.group_origin(caller_session, group).await {
                Some(GroupOrigin::ThisTask) => {
                    ownership
                        .claim_page_if_unowned(caller.clone(), page_id.clone())
                        .await;
                    owner = ownership.owner_of_page(&page_id).await;
                }
                Some(GroupOrigin::OtherTask { stopped }) => earlier_task = Some(stopped),
                None => {}
            }
        }
        let mut value = annotate_page(page, owner.as_ref(), caller, &labels);
        if let Some(stopped) = earlier_task
            && let Value::Object(fields) = &mut value
        {
            let label = if stopped {
                STOPPED_TASK_LABEL
            } else {
                EARLIER_TASK_LABEL
            };
            fields.insert("ownership".to_string(), json!("other-agent"));
            fields.insert("ownerLabel".to_string(), json!(label));
        }
        annotated.push(value);
    }
    annotated
}

/// Page ownership is kept in memory, so a server restart forgets who opened which tab.
/// A tab still in an agent task's remembered group is that task's work, not the user's:
/// listing it as the user's own told a reconnecting agent to leave its own pages alone.
/// Its `[group <id>]` in the listing is what the agent passes to take it back.
pub(crate) const EARLIER_TASK_LABEL: &str =
    "an earlier agent task whose session record is gone, for example after a server restart";

/// A stopped task's group cannot be taken back, so its tabs say so instead of
/// suggesting the agent reclaim them.
pub(crate) const STOPPED_TASK_LABEL: &str = "a stopped agent task; its tabs cannot be taken back";

/// A projected response is never proof that hidden pages disappeared. Perform a
/// fresh global reconcile for this annotation and prune only its complete inventory;
/// a disconnected browser or failed refresh leaves last-known ownership intact.
async fn reconcile_ownership(
    browser: &browseros_core::BrowserSession,
    ownership: &crate::services::sessions::PageOwnership,
) {
    if browser.pages.list().await.is_ok() {
        ownership
            .prune_missing_pages(&browser.pages.known_page_ids().await)
            .await;
    }
}

fn page_id(page: &Value, id_field: &str) -> Option<u32> {
    page.get(id_field)
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
}

fn annotate_page(
    page: &Value,
    owner: Option<&crate::ids::ConvoId>,
    caller: &crate::ids::ConvoId,
    labels: &HashMap<crate::ids::ConvoId, String>,
) -> Value {
    let mut annotated = page.clone();
    let Value::Object(fields) = &mut annotated else {
        return annotated;
    };
    let (ownership, owner_agent_id, owner_label) = match owner {
        None => ("user", Value::Null, Value::Null),
        Some(owner) if owner == caller => (
            "mine",
            Value::String(owner.as_str().to_string()),
            Value::Null,
        ),
        Some(owner) => (
            "other-agent",
            Value::String(owner.as_str().to_string()),
            labels
                .get(owner)
                .cloned()
                .map(Value::String)
                .unwrap_or(Value::Null),
        ),
    };
    fields.insert(
        "ownership".to_string(),
        Value::String(ownership.to_string()),
    );
    fields.insert("ownerAgentId".to_string(), owner_agent_id);
    fields.insert("ownerLabel".to_string(), owner_label);
    annotated
}

fn render_tabs(pages: &[Value]) -> String {
    if pages.is_empty() {
        return "(no open pages)".to_string();
    }
    let mut sections = Vec::new();
    for (header, ownership) in [
        ("Your tabs:", "mine"),
        ("User's tabs:", "user"),
        ("Other agents' tabs:", "other-agent"),
    ] {
        let lines = pages
            .iter()
            .filter(|page| page.get("ownership").and_then(Value::as_str) == Some(ownership))
            .filter_map(format_tab_line)
            .collect::<Vec<_>>();
        if !lines.is_empty() {
            sections.push(format!("{header}\n{}", lines.join("\n")));
        }
    }
    sections.join("\n\n")
}

fn format_tab_line(page: &Value) -> Option<String> {
    let page_id = page.get("page").and_then(Value::as_u64)?;
    let url = page.get("url").and_then(Value::as_str).unwrap_or_default();
    let title = page
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let title = if title.is_empty() {
        String::new()
    } else {
        format!(" ({title})")
    };
    let owner = if page.get("ownership").and_then(Value::as_str) == Some("other-agent") {
        page.get("ownerLabel")
            .and_then(Value::as_str)
            .map(|label| format!(", owned by {label}"))
            .unwrap_or_default()
    } else {
        String::new()
    };
    // Shown for every tab, not only the caller's own, and in the text rather
    // than only the structured content because the text is what the model
    // reads. Restricting it to the caller's own tabs made it unavailable in the
    // one situation it exists for: after a reconnect the agent's tabs are
    // listed as another agent's, which is exactly when it needs the id to ask
    // to rejoin. Withholding it was never a boundary either, since
    // `tab_groups action="list"` already enumerates every group id.
    let group = page
        .get("groupId")
        .and_then(Value::as_str)
        .map(|group| format!(" [group {group}]"))
        .unwrap_or_default();
    Some(format!("[{page_id}] {url}{title}{owner}{group}"))
}

const _: ToolEffect = apply;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The group id has to reach the rendered text, because the text is what the
    /// model reads. Without it an agent cannot name the group it is working in,
    /// so it cannot ask to rejoin that group after a reconnect. The list result
    /// carried only page, url and title until this was wired through.
    #[tokio::test]
    async fn the_group_id_reaches_the_rendered_text_for_the_callers_own_tabs() -> anyhow::Result<()>
    {
        let call =
            crate::api::mcp::test_support::tool_call("tabs", json!({ "action": "list" })).await?;
        let identity = call.identity.as_ref().unwrap_or_else(|| unreachable!());
        call.state
            .sessions
            .ownership()
            .claim_page(identity.ownership_key.clone(), PageId(9))
            .await;
        let result = ToolResult::text(
            "all tabs",
            Some(json!({
                "pages": [
                    { "page": 9, "url": "https://mine.test", "groupId": "G1" },
                    { "page": 4, "url": "https://user.test", "groupId": "G9" }
                ]
            })),
        );
        let annotated = apply(ToolEffectContext {
            call: &call,
            result: &result,
            cancelled: false,
            duration_ms: 1,
        })
        .await
        .unwrap_or_else(|error| panic!("effect failed: {error}"))
        .unwrap_or(result);
        let rendered = annotated
            .content
            .first()
            .and_then(|block| block.as_text())
            .map(|text| text.text.clone())
            .unwrap_or_default();
        assert!(rendered.contains("[group G1]"), "{rendered}");
        // Every section, not only the caller's own tabs. After a reconnect an
        // agent's tabs read as another agent's, and that is precisely when it
        // needs the id in order to ask to rejoin the group.
        assert!(rendered.contains("[group G9]"), "{rendered}");
        Ok(())
    }

    /// After a restart no page has a claim. A tab in this task's remembered group is
    /// the caller's again, one in another task's group reads as an earlier agent's
    /// with the group id to take it back, and only ungrouped tabs read as the user's.
    #[tokio::test]
    async fn unclaimed_tabs_in_remembered_agent_groups_are_not_listed_as_the_users()
    -> anyhow::Result<()> {
        let call =
            crate::api::mcp::test_support::tool_call("tabs", json!({ "action": "list" })).await?;
        let identity = call.identity.as_ref().unwrap_or_else(|| unreachable!());
        call.state
            .targets
            .remember_group(&call.session_id, "G1")
            .await?;
        call.state
            .targets
            .remember_group(&crate::ids::SessionId::new("earlier-task"), "G2")
            .await?;
        let stopped = crate::ids::SessionId::new("stopped-task");
        call.state.targets.remember_group(&stopped, "G3").await?;
        call.state.targets.forget(&stopped).await?;
        let result = ToolResult::text(
            "all tabs",
            Some(json!({
                "pages": [
                    { "page": 9, "url": "https://mine.test", "groupId": "G1" },
                    { "page": 7, "url": "https://earlier.test", "groupId": "G2" },
                    { "page": 4, "url": "https://user.test", "groupId": "USER" },
                    { "page": 5, "url": "https://stopped.test", "groupId": "G3" }
                ]
            })),
        );
        let annotated = apply(ToolEffectContext {
            call: &call,
            result: &result,
            cancelled: false,
            duration_ms: 1,
        })
        .await
        .unwrap_or_else(|error| panic!("effect failed: {error}"))
        .unwrap_or(result);
        let pages = annotated
            .structured_content
            .as_ref()
            .and_then(|value| value["pages"].as_array().cloned())
            .unwrap_or_default();
        assert_eq!(pages[0]["ownership"], "mine");
        assert_eq!(pages[1]["ownership"], "other-agent");
        assert_eq!(pages[1]["ownerLabel"], EARLIER_TASK_LABEL);
        assert_eq!(pages[2]["ownership"], "user");
        assert_eq!(pages[3]["ownership"], "other-agent");
        assert_eq!(pages[3]["ownerLabel"], STOPPED_TASK_LABEL);
        assert_eq!(
            call.state
                .sessions
                .ownership()
                .owner_of_page(&PageId(9))
                .await,
            Some(identity.ownership_key.clone()),
            "this task's tab is claimed back, so acting on it reads as yours too"
        );
        assert_eq!(
            call.state
                .sessions
                .ownership()
                .owner_of_page(&PageId(7))
                .await,
            None,
            "another task's tab is labelled, never taken"
        );
        let rendered = annotated
            .content
            .first()
            .and_then(|block| block.as_text())
            .map(|text| text.text.clone())
            .unwrap_or_default();
        assert!(
            rendered.contains(
                "Other agents' tabs:\n[7] https://earlier.test, owned by an earlier agent task"
            ),
            "{rendered}"
        );
        assert!(rendered.contains("[group G2]"), "{rendered}");
        Ok(())
    }

    #[tokio::test]
    async fn annotates_all_tabs_in_three_ownership_buckets_and_prunes_stale_claims()
    -> anyhow::Result<()> {
        let call =
            crate::api::mcp::test_support::tool_call("tabs", json!({ "action": "list" })).await?;
        let transport = crate::api::mcp::test_support::ProfileConnection::new();
        // Include a fourth global page; the result below projects a different order.
        let fourth = transport.tabs.lock().unwrap_or_else(|p| p.into_inner())[0].clone();
        let mut fourth = fourth;
        fourth["tabId"] = json!(104);
        fourth["targetId"] = json!("T104");
        transport
            .tabs
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(fourth);
        let browser = browseros_core::BrowserSession::new(
            transport,
            browseros_core::BrowserSessionHooks::default(),
        );
        call.state.browser.set_session_for_testing(browser).await;
        let identity = call.identity.as_ref().unwrap_or_else(|| unreachable!());
        let other_session = crate::services::sessions::Session::new(
            crate::ids::SessionId::new("s2"),
            crate::identity::ClientIdentity::Ephemeral {
                slug: "other".to_string(),
                label: "Cowork".to_string(),
            },
            crate::identity::ConversationIdentity::new("other", "bright-beaver".to_string()),
            "Codex".to_string(),
            tokio::time::Instant::now(),
        );
        call.state
            .sessions
            .insert_for_testing(other_session.clone())
            .await;
        call.state
            .sessions
            .ownership()
            .claim_page(identity.ownership_key.clone(), PageId(2))
            .await;
        call.state
            .sessions
            .ownership()
            .claim_page(other_session.convo_id().clone(), PageId(3))
            .await;
        call.state
            .sessions
            .ownership()
            .claim_page(other_session.convo_id().clone(), PageId(9))
            .await;
        let result = ToolResult::text(
            "all tabs",
            Some(json!({
                "pages": [
                    { "page": 2, "url": "https://owned.test", "title": "Owned" },
                    { "page": 4, "url": "https://user.test", "title": "User" },
                    { "page": 3, "url": "https://other.test", "title": "Other" }
                ]
            })),
        );
        let annotated = apply(ToolEffectContext {
            call: &call,
            result: &result,
            cancelled: false,
            duration_ms: 1,
        })
        .await
        .unwrap_or_else(|error| panic!("effect failed: {error}"))
        .unwrap_or(result);
        assert_eq!(
            annotated.structured_content,
            Some(json!({
                "pages": [
                    {
                        "page": 2,
                        "url": "https://owned.test",
                        "title": "Owned",
                        "ownership": "mine",
                        "ownerAgentId": "codex-agile-alpaca",
                        "ownerLabel": null
                    },
                    {
                        "page": 4,
                        "url": "https://user.test",
                        "title": "User",
                        "ownership": "user",
                        "ownerAgentId": null,
                        "ownerLabel": null
                    },
                    {
                        "page": 3,
                        "url": "https://other.test",
                        "title": "Other",
                        "ownership": "other-agent",
                        "ownerAgentId": "other-bright-beaver",
                        "ownerLabel": "Cowork"
                    }
                ]
            }))
        );
        assert_eq!(
            annotated.content,
            vec![ContentBlock::text(
                "Your tabs:\n[2] https://owned.test (Owned)\n\nUser's tabs:\n[4] https://user.test (User)\n\nOther agents' tabs:\n[3] https://other.test (Other), owned by Cowork"
            )]
        );
        assert_eq!(
            call.state
                .sessions
                .ownership()
                .owner_of_page(&PageId(9))
                .await,
            None
        );
        Ok(())
    }

    #[tokio::test]
    async fn projected_listing_prunes_only_after_fresh_global_inventory() -> anyhow::Result<()> {
        use crate::api::mcp::test_support::{ProfileConnection, tool_call};
        use std::sync::atomic::Ordering;
        let call = tool_call("tabs", json!({"action":"list"})).await?;
        let transport = ProfileConnection::new();
        let browser = browseros_core::BrowserSession::new(
            transport.clone(),
            browseros_core::BrowserSessionHooks::default(),
        );
        browser.pages.list().await?;
        call.state.browser.set_session_for_testing(browser).await;
        let caller = call
            .identity
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("identity missing"))?
            .ownership_key
            .clone();
        let ownership = call.state.sessions.ownership();
        ownership.claim_page(caller.clone(), PageId(1)).await;
        ownership.claim_page(caller.clone(), PageId(2)).await;
        ownership.claim_page(caller.clone(), PageId(99)).await;
        let projected = vec![json!({"pageId":1})];
        let annotated = annotate_pages_with_ownership(
            &call.state,
            &caller,
            &call.session_id,
            &projected,
            "pageId",
        )
        .await;
        assert_eq!(annotated[0]["ownership"], "mine");
        assert_eq!(
            ownership.owner_of_page(&PageId(2)).await,
            Some(caller.clone()),
            "a hidden live page keeps its claim"
        );
        assert_eq!(ownership.owner_of_page(&PageId(99)).await, None);
        transport
            .tabs
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .retain(|tab| tab["tabId"] != 102);
        transport.fail_inventory.store(true, Ordering::SeqCst);
        annotate_pages_with_ownership(&call.state, &caller, &call.session_id, &projected, "pageId")
            .await;
        assert_eq!(
            ownership.owner_of_page(&PageId(2)).await,
            Some(caller.clone()),
            "failed refresh is not proof of disappearance"
        );
        transport.fail_inventory.store(false, Ordering::SeqCst);
        annotate_pages_with_ownership(&call.state, &caller, &call.session_id, &projected, "pageId")
            .await;
        assert_eq!(
            ownership.owner_of_page(&PageId(2)).await,
            None,
            "fresh global reconcile removes the closed hidden page"
        );
        Ok(())
    }

    #[tokio::test]
    async fn empty_tabs_list_keeps_the_ts_empty_state() -> anyhow::Result<()> {
        let call =
            crate::api::mcp::test_support::tool_call("tabs", json!({ "action": "list" })).await?;
        let result = ToolResult::text("all tabs", Some(json!({ "pages": [] })));
        let annotated = apply(ToolEffectContext {
            call: &call,
            result: &result,
            cancelled: false,
            duration_ms: 1,
        })
        .await?
        .unwrap_or(result);
        assert_eq!(
            annotated.content,
            vec![ContentBlock::text("(no open pages)")]
        );
        assert_eq!(annotated.structured_content, Some(json!({ "pages": [] })));
        Ok(())
    }
}
