//! Tells an agent whose tab it just acted on.
//!
//! # Ownership is a LABEL, never a permission
//!
//! This module exists so an agent knows whose tab it is looking at: the user's,
//! another agent's, or its own. It must never gate a dispatch, and nothing here may
//! turn a result into an error. Agents are allowed to act on the user's tabs and on
//! other agents' tabs. This browser exists for agents, and the user grants that
//! access by setting it up and signing it in.
//!
//! There was a guard here once, `guards::page_ownership`, that rejected any dispatch
//! against a page the calling conversation did not own. Two things followed, both bad:
//!
//! 1. The user's own tabs became permanently unreachable. The guard's own comment
//!    conceded it: unclaimed user pages were rejected and never auto-claimed. An agent
//!    could not act on a tab the user had opened for it.
//! 2. Because ownership keys on a per-session id, and the 2026-07-28 MCP revision
//!    removed protocol-level sessions, any lost session handle minted a new identity
//!    and orphaned the agent's own pages mid-task. A label was deciding access, so
//!    losing the label lost the work.
//!
//! Both were the same mistake: treating a label as a boundary. The guard is gone and
//! must not come back.
//!
//! If a future change needs to restrict what an agent may touch, that is a consent
//! decision belonging to the user, expressed somewhere the user can see and change.
//! It does not belong here, and it is not ownership.
//!
//! The rule: **ownership answers "whose is this", never "may I".**

use crate::{
    api::mcp::{
        dispatch::{ToolEffect, ToolEffectContext, extract_page_id},
        tab_grouping,
    },
    services::sessions::GroupOrigin,
};
use browseros_core::PageId;
use browseros_mcp::ToolResult;
use futures_util::future::BoxFuture;

/// The same-client note's advice to rejoin the earlier task's tab group. `tab_grouping`
/// rewrites it under explicit grouping, where that task never had a group to rejoin.
pub(crate) const RECLAIM_ADVICE: &str = "If that was you and you are continuing that work, pass its tab group id as groupId on tabs action=\"new\" to take it back; tabs action=\"list\" reports the id.";

/// Appends a one-line note when the acted-on page belongs to someone else.
///
/// Returns `None` far more often than not: the common case is an agent working in its
/// own tab, which needs no annotation. Silence means "yours".
pub fn apply(context: ToolEffectContext<'_>) -> BoxFuture<'_, anyhow::Result<Option<ToolResult>>> {
    Box::pin(async move {
        // Nothing to say about a call that failed for its own reasons.
        if context.result.is_error {
            return Ok(None);
        }
        let Some(identity) = &context.call.identity else {
            return Ok(None);
        };
        // `run` has no top-level page argument, so the outer arguments cannot say which
        // pages a script touched. The script hook recorded them; report those instead.
        if let Some(notice) = run_script_notice(context.call) {
            return Ok(Some(append_notice(context.result, notice)));
        }
        let Some(page_id) = extract_page_id(context.call) else {
            return Ok(None);
        };
        let page_id = PageId(page_id);

        // Close cleanup releases the claim before this runs, so a close reads the
        // owner dispatch recorded up front. A call that skipped that step falls
        // back to the live claim.
        let owner = match (
            &context.call.owner_before_close,
            context.call.flags.close_page,
        ) {
            (Some(owner), true) => Some(owner.clone()),
            _ => context.call.state.sessions.owner_of_page(&page_id).await,
        };
        let notice = match owner {
            // Claimed by this conversation: the ordinary case, say nothing.
            Some(owner) if owner == identity.ownership_key => return Ok(None),
            Some(owner) => {
                // Same source `tabs list` labels from, so a page reads the same way
                // whether the agent listed it or acted on it.
                let label = context
                    .call
                    .state
                    .sessions
                    .snapshot()
                    .await
                    .into_iter()
                    .find(|session| session.convo_id() == &owner)
                    .map_or_else(
                        || owner.as_str().to_string(),
                        |session| session.agent().label().to_string(),
                    );
                // A reconnect gives one client a new conversation, so an agent
                // reading its own earlier tab lands here with its own name in
                // `label`. Saying only "another agent" told it to abandon its
                // own work, so the note names the group to pass back when the
                // owner is in fact itself.
                //
                // A live session answers this exactly. A retired one is gone
                // from the snapshot while its claims survive until reaping, so
                // that case falls back to reading the slug off the conversation
                // id, which is the only attribution left.
                let same_client = context
                    .call
                    .state
                    .sessions
                    .snapshot()
                    .await
                    .into_iter()
                    .find(|session| session.convo_id() == &owner)
                    .map_or_else(
                        || crate::identity::convo_id_belongs_to_slug(&owner, identity.agent.slug()),
                        |session| session.agent().slug() == identity.agent.slug(),
                    );
                if same_client {
                    let note = format!(
                        "Note: page {} was opened by {label} in an earlier session. \
                         {RECLAIM_ADVICE} Otherwise you are still allowed to use it: leave it as \
                         you found it unless the user asked you to change it.",
                        page_id.0
                    );
                    tab_grouping::text(&note, context.call.state.config.behavior.tab_grouping)
                        .into_owned()
                } else {
                    format!(
                        "Note: page {} belongs to another agent ({label}). You are allowed to use it; \
                         leave it as you found it unless the user asked you to change it.",
                        page_id.0
                    )
                }
            }
            None => match closed_or_unclaimed_origin(context.call, identity, &page_id).await {
                Some((_, GroupOrigin::ThisTask)) => return Ok(None),
                Some((group, GroupOrigin::OtherTask { stopped })) => {
                    let automatic = context
                        .call
                        .state
                        .config
                        .behavior
                        .tab_grouping
                        .is_automatic();
                    if context.call.flags.close_page {
                        format!(
                            "Note: page {}, which you closed, was in tab group {group}, which an \
                             earlier agent task opened; its session record is gone, for example after \
                             a server restart.",
                            page_id.0
                        )
                    } else {
                        let advice = reclaim_advice(&group, stopped, automatic);
                        format!(
                            "Note: page {} is in tab group {group}, which an earlier agent task opened; \
                             its session record is gone, for example after a server restart. {advice} \
                             Otherwise you are still allowed to use it: leave it as you found it unless \
                             the user asked you to change it.",
                            page_id.0
                        )
                    }
                }
                // No claim and no agent group means the user opened it themselves.
                None => format!(
                    "Note: page {} is one of the user's own tabs, not opened by an agent. You are \
                     allowed to use it; leave it as you found it unless the user asked you to change it.",
                    page_id.0
                ),
            },
        };

        Ok(Some(append_notice(context.result, notice)))
    })
}

/// A closed page can no longer be looked up, so a close reads the origin dispatch
/// captured before the tab went away.
async fn closed_or_unclaimed_origin(
    call: &crate::api::mcp::dispatch::ToolCall,
    identity: &crate::api::mcp::dispatch::ToolIdentity,
    page_id: &PageId,
) -> Option<(String, GroupOrigin)> {
    if call.flags.close_page {
        return call.origin_before_close.clone();
    }
    unclaimed_page_origin(call, identity, page_id).await
}

/// What an agent can do about a page an earlier task left in `group`. Under explicit
/// grouping the server never adopts a group for the agent, so it keeps using the page.
fn reclaim_advice(group: &str, stopped: bool, automatic: bool) -> String {
    if stopped {
        "That task was stopped, so it cannot be taken back.".to_string()
    } else if automatic {
        format!(
            "If that was you and you are continuing that work, pass groupId {group} on tabs \
             action=\"new\" to take it back."
        )
    } else {
        "If that was you, carry on in it.".to_string()
    }
}

/// How a `run` script's notice names a page left by an earlier agent task.
pub(crate) fn earlier_task_owner(group: &str, stopped: bool, automatic: bool) -> String {
    format!(
        "an earlier agent task whose session record is gone (tab group {group}; {})",
        reclaim_advice(group, stopped, automatic)
    )
}

/// The agent task behind an unclaimed page, read from the durable record of the tab
/// group it sits in. Ownership claims are in memory and a server restart drops them;
/// a page in this task's own group is claimed back here, so silence keeps meaning "yours".
pub(crate) async fn unclaimed_page_origin(
    call: &crate::api::mcp::dispatch::ToolCall,
    identity: &crate::api::mcp::dispatch::ToolIdentity,
    page_id: &PageId,
) -> Option<(String, GroupOrigin)> {
    // Read the group from what dispatch already knows: the pre-execution snapshot, or the
    // in-memory page cache. A browser round trip on every unclaimed tab would tax the
    // common user-tab case for a rare restart.
    let cached = match &call.page_snapshot {
        Some(snapshot) if &snapshot.page_id == page_id => Some(snapshot.clone()),
        _ => match &call.browser_session {
            Some(browser) => browser.pages.get_info(page_id.clone()).await,
            None => None,
        },
    };
    let group = cached?.group_id?;
    let origin = call
        .state
        .targets
        .group_origin(&call.session_id, &group)
        .await?;
    if origin == GroupOrigin::ThisTask {
        call.state
            .sessions
            .ownership()
            .claim_page_if_unowned(identity.ownership_key.clone(), page_id.clone())
            .await;
    }
    Some((group, origin))
}

/// Summarises the pages a `run` script touched that were not its own.
fn run_script_notice(call: &crate::api::mcp::dispatch::ToolCall) -> Option<String> {
    let pages = call.foreign_pages.lock().ok()?;
    if pages.is_empty() {
        return None;
    }
    let listed = pages
        .iter()
        .map(|(page, owner)| format!("page {page} belongs to {owner}"))
        .collect::<Vec<_>>()
        .join("; ");
    Some(format!(
        "Note: this script used tabs that are not yours. {listed}. You are allowed to use \
         them; leave them as you found them unless the user asked you to change them."
    ))
}

/// Adds the note as an extra text block, leaving the original content untouched so a
/// caller parsing the first block is unaffected.
fn append_notice(result: &ToolResult, notice: String) -> ToolResult {
    let mut annotated = result.clone();
    annotated
        .content
        .push(rmcp::model::ContentBlock::text(notice));
    annotated
}

const _: ToolEffect = apply;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::mcp::dispatch::ToolEffectContext;
    use crate::ids::ConvoId;
    use rmcp::model::ContentBlock;
    use serde_json::json;

    fn text_of(result: &ToolResult) -> String {
        result
            .content
            .iter()
            .filter_map(|block| match block {
                ContentBlock::Text(text) => Some(text.text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    async fn run(
        call: &crate::api::mcp::dispatch::ToolCall,
        result: &ToolResult,
    ) -> Option<ToolResult> {
        apply(ToolEffectContext {
            call,
            result,
            cancelled: false,
            duration_ms: 1,
        })
        .await
        .unwrap_or(None)
    }

    /// A reconnect gives one client a new conversation, so an agent reading its
    /// own earlier tab sees its own name as the owner. Telling it only that the
    /// page is another agent's made a careful agent abandon its own work, so the
    /// note has to say it can take it back.
    #[tokio::test]
    async fn an_own_earlier_session_is_named_as_reclaimable() -> anyhow::Result<()> {
        let call = crate::api::mcp::test_support::tool_call(
            "evaluate_in_page",
            serde_json::json!({ "page": 7, "code": "return 1" }),
        )
        .await?;
        let text = note_on_own_earlier_page(&call).await?;
        assert!(text.contains("earlier session"), "{text}");
        assert!(text.contains("groupId"), "names the way back: {text}");
        assert!(
            !text.contains("belongs to another agent"),
            "must not tell an agent its own work is someone else's: {text}"
        );
        Ok(())
    }

    /// Without server-made groups there is no group to take back, so the note keeps the
    /// attribution and drops the way back through one.
    #[tokio::test]
    async fn an_own_earlier_session_names_no_group_under_explicit_grouping() -> anyhow::Result<()> {
        use crate::config::{Behavior, ServerMode};
        let call = crate::api::mcp::test_support::tool_call_with_behavior(
            "evaluate_in_page",
            serde_json::json!({ "page": 7, "code": "return 1" }),
            ServerMode::Hosted,
            Behavior::defaults(ServerMode::Hosted),
        )
        .await?;
        let text = note_on_own_earlier_page(&call).await?;
        assert!(text.contains("earlier session"), "{text}");
        assert!(text.contains("If that was you, carry on in it."), "{text}");
        assert!(!text.contains("group"), "{text}");
        Ok(())
    }

    /// The note an agent gets on page 7, which an earlier conversation of its own client
    /// opened: what a reconnect leaves behind.
    async fn note_on_own_earlier_page(
        call: &crate::api::mcp::dispatch::ToolCall,
    ) -> anyhow::Result<String> {
        let identity = call.identity.as_ref().unwrap_or_else(|| unreachable!());
        // Same client, earlier conversation: what a reconnect leaves behind.
        let earlier = crate::services::sessions::Session::new(
            crate::ids::SessionId::new("earlier"),
            identity.agent.clone(),
            crate::identity::ConversationIdentity::new(identity.agent.slug(), "prior".to_string()),
            identity.agent_label.clone(),
            tokio::time::Instant::now(),
        );
        call.state
            .sessions
            .insert_for_testing(earlier.clone())
            .await;
        call.state
            .sessions
            .ownership()
            .claim_page(earlier.convo_id().clone(), PageId(7))
            .await;
        let result = ToolResult::text("script returned 1", None);
        let annotated = apply(ToolEffectContext {
            call,
            result: &result,
            cancelled: false,
            duration_ms: 1,
        })
        .await?
        .ok_or_else(|| anyhow::anyhow!("expected a notice"))?;
        Ok(text_of(&annotated))
    }

    /// The retired case, which is the common one: the earlier session has left
    /// the live snapshot but its claims survive until reaping, so the only
    /// attribution left is the slug on the conversation id.
    #[tokio::test]
    async fn an_own_retired_session_is_still_named_as_reclaimable() -> anyhow::Result<()> {
        let call = crate::api::mcp::test_support::tool_call(
            "evaluate_in_page",
            serde_json::json!({ "page": 7, "code": "return 1" }),
        )
        .await?;
        let slug = call
            .identity
            .as_ref()
            .unwrap_or_else(|| unreachable!())
            .agent
            .slug()
            .to_string();
        // No session inserted: the conversation is gone, the claim is not.
        call.state
            .sessions
            .ownership()
            .claim_page(ConvoId::new(format!("{slug}-prior")), PageId(7))
            .await;
        let result = ToolResult::text("script returned 1", None);
        let annotated = apply(ToolEffectContext {
            call: &call,
            result: &result,
            cancelled: false,
            duration_ms: 1,
        })
        .await
        .unwrap_or_else(|error| panic!("effect failed: {error}"))
        .unwrap_or_else(|| panic!("expected a notice"));
        let text = text_of(&annotated);
        assert!(text.contains("earlier session"), "{text}");
        assert!(text.contains("groupId"), "names the way back: {text}");
        Ok(())
    }

    /// The incident that started this, replayed. A page claimed by a different
    /// conversation, which is what a lost session handle produces, must still be usable.
    /// This is the assertion the old guard failed.
    #[tokio::test]
    async fn another_conversations_page_is_usable_and_labelled() -> anyhow::Result<()> {
        let call =
            crate::api::mcp::test_support::tool_call("navigate", json!({ "page": 7 })).await?;
        call.state
            .sessions
            .ownership()
            .claim_page(ConvoId::new("other"), PageId(7))
            .await;

        let ok = ToolResult::text("navigated", None);
        let annotated = run(&call, &ok).await;

        let annotated = annotated.unwrap_or_else(|| panic!("expected a notice"));
        assert!(!annotated.is_error, "ownership must never fail a call");
        let text = text_of(&annotated);
        assert!(text.contains("navigated"), "original result lost: {text}");
        assert!(text.contains("another agent"), "{text}");
        assert!(text.contains("You are allowed to use it"), "{text}");
        Ok(())
    }

    /// A page with no claim at all is one the user opened. Agents may use those too.
    #[tokio::test]
    async fn a_user_tab_is_usable_and_identified_as_theirs() -> anyhow::Result<()> {
        let call =
            crate::api::mcp::test_support::tool_call("navigate", json!({ "page": 3 })).await?;
        let ok = ToolResult::text("navigated", None);

        let annotated = run(&call, &ok)
            .await
            .unwrap_or_else(|| panic!("expected a notice"));
        assert!(!annotated.is_error);
        let text = text_of(&annotated);
        assert!(text.contains("user's own tabs"), "{text}");
        Ok(())
    }

    /// A restart drops every claim, so an unclaimed page used to read as the user's own
    /// even when an agent task opened it. The durable group record still knows better:
    /// this task's page is claimed back silently, and another task's page names the
    /// group to take it back instead of calling it the user's.
    #[tokio::test]
    async fn an_unclaimed_page_in_an_agent_group_is_not_called_the_users() -> anyhow::Result<()> {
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

        let mut call =
            crate::api::mcp::test_support::tool_call("navigate", json!({ "page": earlier }))
                .await?;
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
        let ok = ToolResult::text("navigated", None);
        let text = text_of(
            &run(&call, &ok)
                .await
                .unwrap_or_else(|| panic!("expected a notice")),
        );
        assert!(!text.contains("user's own"), "{text}");
        assert!(text.contains("tab group G2"), "{text}");
        assert!(text.contains("pass groupId G2"), "{text}");

        call.raw_args = json!({ "page": mine });
        assert!(
            run(&call, &ok).await.is_none(),
            "this task's page is yours again"
        );
        let owner = call
            .identity
            .as_ref()
            .unwrap_or_else(|| panic!("identity"))
            .ownership_key
            .clone();
        assert_eq!(
            call.state
                .sessions
                .ownership()
                .owner_of_page(&PageId(mine))
                .await,
            Some(owner)
        );
        Ok(())
    }

    /// A closed page can no longer be looked up, so the notice reads the group origin
    /// dispatch captured before the close instead of calling it the user's tab.
    #[tokio::test]
    async fn closing_an_earlier_tasks_tab_is_not_called_the_users() -> anyhow::Result<()> {
        let mut call =
            crate::api::mcp::test_support::tool_call("navigate", json!({ "page": 42 })).await?;
        call.flags.close_page = true;
        call.origin_before_close =
            Some(("G2".to_string(), GroupOrigin::OtherTask { stopped: false }));
        let ok = ToolResult::text("closed", None);
        let text = text_of(
            &run(&call, &ok)
                .await
                .unwrap_or_else(|| panic!("expected a notice")),
        );
        assert!(!text.contains("user's own"), "{text}");
        assert!(
            text.contains("which you closed, was in tab group G2"),
            "{text}"
        );
        assert!(!text.contains("take it back"), "{text}");

        call.origin_before_close = Some(("G1".to_string(), GroupOrigin::ThisTask));
        assert!(
            run(&call, &ok).await.is_none(),
            "closing your own tab is silent"
        );
        Ok(())
    }

    /// Under explicit grouping the server never adopts a group for the agent, so the
    /// note must not tell it to pass groupId to take a page back.
    #[test]
    fn explicit_grouping_does_not_offer_group_reclaim() {
        assert!(reclaim_advice("G2", false, true).contains("pass groupId G2"));
        let explicit = reclaim_advice("G2", false, false);
        assert!(!explicit.contains("groupId"), "{explicit}");
        assert!(reclaim_advice("G2", true, false).contains("cannot be taken back"));
        assert!(!earlier_task_owner("G2", false, false).contains("groupId"));
    }

    /// The common case stays quiet. Silence means the page is yours.
    #[tokio::test]
    async fn your_own_page_is_not_annotated() -> anyhow::Result<()> {
        let call =
            crate::api::mcp::test_support::tool_call("navigate", json!({ "page": 9 })).await?;
        let owner = call
            .identity
            .as_ref()
            .unwrap_or_else(|| panic!("identity"))
            .ownership_key
            .clone();
        call.state
            .sessions
            .ownership()
            .claim_page(owner, PageId(9))
            .await;

        let ok = ToolResult::text("navigated", None);
        assert!(run(&call, &ok).await.is_none(), "own pages need no notice");
        Ok(())
    }

    /// `run` takes no `page` argument, so without the script hook's record the agent
    /// would be told nothing about the tabs its script actually used.
    #[tokio::test]
    async fn a_run_script_reports_the_foreign_pages_it_touched() -> anyhow::Result<()> {
        let call =
            crate::api::mcp::test_support::tool_call("run", json!({ "code": "return 1" })).await?;
        {
            let mut pages = call
                .foreign_pages
                .lock()
                .map_err(|_| anyhow::anyhow!("foreign_pages poisoned"))?;
            pages.insert(7, "another agent (research)".to_string());
            pages.insert(9, "the user".to_string());
        }

        let ok = ToolResult::text("script returned 1", None);
        let annotated = run(&call, &ok)
            .await
            .unwrap_or_else(|| panic!("expected a notice"));
        assert!(!annotated.is_error, "ownership must never fail a call");
        let text = text_of(&annotated);
        assert!(text.contains("script returned 1"), "original lost: {text}");
        assert!(
            text.contains("page 7 belongs to another agent (research)"),
            "{text}"
        );
        assert!(text.contains("page 9 belongs to the user"), "{text}");
        Ok(())
    }

    /// A script that stayed in its own tabs is not annotated.
    #[tokio::test]
    async fn a_run_script_in_its_own_tabs_is_quiet() -> anyhow::Result<()> {
        let call =
            crate::api::mcp::test_support::tool_call("run", json!({ "code": "return 1" })).await?;
        let ok = ToolResult::text("script returned 1", None);
        assert!(run(&call, &ok).await.is_none());
        Ok(())
    }

    /// A call that failed on its own merits is left alone; ownership never comments on
    /// somebody else's error.
    #[tokio::test]
    async fn a_failed_call_is_left_untouched() -> anyhow::Result<()> {
        let call =
            crate::api::mcp::test_support::tool_call("navigate", json!({ "page": 7 })).await?;
        call.state
            .sessions
            .ownership()
            .claim_page(ConvoId::new("other"), PageId(7))
            .await;

        let failed = ToolResult::error("navigation failed");
        assert!(run(&call, &failed).await.is_none());
        Ok(())
    }
}
