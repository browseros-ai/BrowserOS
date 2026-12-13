//! Observer-context stamp on every tool result (Issue 9).
//!
//! A page's content never says which profile, session, tab group, or server
//! generation produced it, so two true observations of different browser
//! states read as a contradiction. This stamp is the additive answer: a
//! small `neoStamp` object in structured content, mirrored to `_meta` under
//! `com.browseros.neo/stamp` at the wire boundary, plus a one-line text
//! rendering on page-bearing results (the part a model client actually
//! shows). Every field is always present and `null` when unknown, so a
//! client can rely on the shape; nothing existing is renamed or removed.
//!
//! Ownership here is a label, exactly as in `effects::page_ownership_notice`:
//! it says whose tab this was, never whether the call may use it. The stamp
//! never turns a result into an error and never gates a dispatch.
//!
//! The server boot id is minted once per process in `AppState`; a watchdog
//! restart changes it, which is how a client tells "page gone" from
//! "server restarted, reclaim your tabs" (see `PageOwnership::reclaim_group`).

use crate::{
    AppState,
    api::mcp::dispatch::{ToolEffect, ToolEffectContext, page_id},
    ids::{ConvoId, SessionId},
};
use browseros_core::{PageId, TargetSource};
use browseros_mcp::ToolResult;
use futures_util::future::BoxFuture;
use rmcp::model::{CallToolResult, ContentBlock, MetaObject};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use uuid::Uuid;

/// Structured-content field carrying the stamp. Declared in every tool's
/// output schema by `session_handle::offer`, like the session handle.
pub(crate) const STAMP_FIELD: &str = "neoStamp";
/// `_meta` key the stamp is mirrored under at the wire boundary.
pub(crate) const STAMP_META_KEY: &str = "com.browseros.neo/stamp";
pub(crate) const STAMP_OUTPUT_DESCRIPTION: &str = "Observer context for this result: serverBootId, observedAt, sessionId, convoId, profileId, pageId, groupId, tabGroupTitle, ownership. Additive; ignore if unused.";

/// A fresh boot id for one server process lifetime.
#[must_use]
pub fn mint_boot_id() -> String {
    Uuid::new_v4().to_string()
}

/// Stamp fields, resolved by the caller from whatever it has at hand (a
/// dispatch `ToolCall`, or a Playwright run's session). `None` renders as
/// an explicit JSON `null`, never a missing key.
#[derive(Debug, Clone, Default)]
pub(crate) struct StampFields {
    pub tool: Option<String>,
    pub session_id: Option<String>,
    pub convo_id: Option<String>,
    pub agent_label: Option<String>,
    pub page_id: Option<u32>,
    pub profile_id: Option<String>,
    pub profile_name: Option<String>,
    pub profile_directory: Option<String>,
    pub browser_target: Option<String>,
    pub group_id: Option<String>,
    pub tab_group_title: Option<String>,
    pub ownership: Option<String>,
    pub owner_agent_id: Option<String>,
    pub owner_label: Option<String>,
}

fn null_or(value: &Option<String>) -> Value {
    value.clone().map_or(Value::Null, Value::String)
}

/// The stamp object. `profileId` and `browserProfileId` carry the same
/// native browser-profile id (the former is the short name clients ask
/// for, the latter is the codebase's name for the same value).
#[must_use]
pub fn stamp_json(boot_id: &str, observed_at_ms: i64, fields: &StampFields) -> Value {
    json!({
        "serverBootId": boot_id,
        "observedAt": observed_at_ms,
        "tool": null_or(&fields.tool),
        "sessionId": null_or(&fields.session_id),
        "convoId": null_or(&fields.convo_id),
        "agentLabel": null_or(&fields.agent_label),
        "pageId": fields.page_id.map_or(Value::Null, |page| json!(page)),
        "profileId": null_or(&fields.profile_id),
        "browserProfileId": null_or(&fields.profile_id),
        "profileName": null_or(&fields.profile_name),
        "profileDirectory": null_or(&fields.profile_directory),
        "browserTarget": null_or(&fields.browser_target),
        "groupId": null_or(&fields.group_id),
        "tabGroupTitle": null_or(&fields.tab_group_title),
        "ownership": null_or(&fields.ownership),
        "ownerAgentId": null_or(&fields.owner_agent_id),
        "ownerLabel": null_or(&fields.owner_label),
    })
}

/// One-line rendering for content-only clients. The boot id is shortened to
/// its first 8 characters; the full id is in structured content and `_meta`.
#[must_use]
pub fn stamp_line(stamp: &Value) -> String {
    let text = |key: &str| {
        stamp
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or("-")
            .to_string()
    };
    let boot = text("serverBootId");
    let boot_short: String = boot.chars().take(8).collect();
    let group = stamp
        .get("tabGroupTitle")
        .and_then(Value::as_str)
        .filter(|title| !title.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| text("groupId"));
    format!(
        "[browseros-neo server:{boot_short} profile:{} session:{} group:{group} ownership:{}]",
        text("profileId"),
        text("sessionId"),
        text("ownership")
    )
}

/// Mirrors a stamp onto a wire result: `_meta`, structured content when it
/// is an object, and the text line. Used by the Playwright `run` path,
/// which bypasses the dispatch effects below.
pub(crate) fn attach_to_call_result(result: &mut CallToolResult, stamp: &Value) {
    result
        .meta
        .get_or_insert_with(MetaObject::new)
        .insert(STAMP_META_KEY.to_string(), stamp.clone());
    if let Some(Value::Object(structured)) = result.structured_content.as_mut() {
        structured.insert(STAMP_FIELD.to_string(), stamp.clone());
    }
    result.content.push(ContentBlock::text(stamp_line(stamp)));
}

/// The ownership bucket for one page, from the caller's seat. Mirrors the
/// labels `tabs list` already computes: unclaimed is the user's tab.
async fn ownership_of(
    state: &AppState,
    page_id: Option<PageId>,
    caller: Option<&ConvoId>,
) -> (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<ConvoId>,
) {
    let Some(page_id) = page_id else {
        return (None, None, None, None);
    };
    let owner = state.sessions.owner_of_page(&page_id).await;
    let (ownership, owner_agent_id) = match (&owner, caller) {
        (None, _) => ("user".to_string(), None),
        (Some(owner), Some(caller)) if owner == caller => {
            ("mine".to_string(), Some(owner.as_str().to_string()))
        }
        (Some(owner), _) => ("other-agent".to_string(), Some(owner.as_str().to_string())),
    };
    let owner_label = match &owner {
        Some(owner) if Some(owner) != caller => state
            .sessions
            .snapshot()
            .await
            .into_iter()
            .find(|session| session.convo_id() == owner)
            .map(|session| session.agent().label().to_string()),
        _ => None,
    };
    (Some(ownership), owner_agent_id, owner_label, owner)
}

/// Group id/title for a result: the page's own group when known (its
/// owner's group record first, then the caller's), else the caller's
/// current group, else the group this call was routed into.
async fn group_of(
    state: &AppState,
    owner: &Option<ConvoId>,
    caller: &ConvoId,
    page_group: Option<String>,
    default_group: &Option<String>,
) -> (Option<String>, Option<String>) {
    let mut candidates: Vec<ConvoId> = Vec::new();
    if let Some(owner) = owner {
        candidates.push(owner.clone());
    }
    if !candidates.contains(caller) {
        candidates.push(caller.clone());
    }
    let mut group_id = page_group;
    let mut title = None;
    for convo in &candidates {
        let Some(group) = state.sessions.ownership().tab_group_state(convo).await else {
            continue;
        };
        match (&group_id, &group.group_ref) {
            (Some(wanted), Some(actual)) if wanted == actual => {
                title = group.desired_title;
                break;
            }
            (None, Some(actual)) => {
                group_id = Some(actual.clone());
                title = group.desired_title;
                break;
            }
            _ => {}
        }
    }
    if group_id.is_none() {
        group_id = default_group.clone();
    }
    (group_id, title)
}

/// The stamp for one dispatched granular call. Runs after the
/// ownership/group/scope effects, so ownership claims, tabs-list reclaim,
/// and session naming have already landed when it reads.
pub(crate) async fn stamp_for_call(
    state: &AppState,
    call: &crate::api::mcp::dispatch::ToolCall,
    result: &ToolResult,
) -> Value {
    let identity = call.identity.as_ref();
    let caller = identity.map(|identity| identity.ownership_key.clone());
    let mut fields = StampFields {
        tool: Some(call.tool().name.to_string()),
        session_id: Some(call.session_id.as_str().to_string()),
        convo_id: caller.as_ref().map(|convo| convo.as_str().to_string()),
        agent_label: identity.map(|identity| identity.agent_label.clone()),
        browser_target: Some("unbound".to_string()),
        ..StampFields::default()
    };

    // A granular `run` script has no single page argument; the script hook
    // recorded the foreign pages it touched, which is its ownership story.
    let mut foreign: Vec<(u32, String)> = Vec::new();
    if call.tool().name == "run"
        && let Ok(pages) = call.foreign_pages.lock()
    {
        foreign = pages
            .iter()
            .map(|(page, label)| (*page, label.clone()))
            .collect();
    }

    let page_id = page_id(call, result);
    let info = match (page_id.clone(), &call.browser_session) {
        (Some(page), Some(browser)) => browser.pages.get_info(page).await,
        _ => None,
    };
    let info = info.or_else(|| {
        call.page_snapshot
            .as_ref()
            .filter(|snapshot| Some(snapshot.page_id.clone()) == page_id)
            .cloned()
    });

    // Profile: the page's own profile wins, then the captured target
    // binding, then the session's persisted selection.
    if let Some(profile) = info
        .as_ref()
        .and_then(|info| info.browser_profile_id.as_ref())
    {
        fields.profile_id = Some(profile.as_str().to_string());
    }
    if let Some(view) = call.view.as_ref()
        && let Ok(Some(scope)) = view.scope()
    {
        fields.browser_target = Some(match scope.source {
            TargetSource::Explicit => "explicit".to_string(),
            TargetSource::Default => "default".to_string(),
        });
        if fields.profile_id.is_none() {
            fields.profile_id = Some(scope.binding.intent.browser_profile_id.as_str().to_string());
        }
        fields.profile_name = Some(scope.binding.intent.name.clone());
        fields.profile_directory = Some(scope.binding.intent.directory.clone());
    }
    if fields.profile_id.is_none()
        && let Some(binding) = state.targets.get(&call.session_id).await
    {
        fields.browser_target = Some("explicit".to_string());
        fields.profile_id = Some(binding.intent.browser_profile_id.as_str().to_string());
        fields.profile_name = Some(binding.intent.name.clone());
        fields.profile_directory = Some(binding.intent.directory.clone());
    }

    // A close releases the claim in an earlier effect; dispatch captured
    // the owner up front (the same read `page_ownership_notice` makes).
    let owner_for_stamp = if call.flags.close_page {
        call.owner_before_close.clone()
    } else {
        None
    };
    let page_for_ownership = page_id.clone();
    let (mut ownership, owner_agent_id, owner_label, owner) = match &owner_for_stamp {
        // A close releases the claim in an earlier effect; the dispatch
        // captured the owner up front, so read the stamp from that.
        Some(owner) => {
            let bucket = match &caller {
                Some(caller) if caller == owner => "mine",
                Some(_) => "other-agent",
                None => "other-agent",
            };
            (
                Some(bucket.to_string()),
                Some(owner.as_str().to_string()),
                None,
                Some(owner.clone()),
            )
        }
        None => ownership_of(state, page_for_ownership, caller.as_ref()).await,
    };
    fields.owner_agent_id = owner_agent_id;
    fields.owner_label = owner_label;

    let mut resolved_page = page_id;
    if let Some((foreign_page, _)) = foreign.first()
        && resolved_page.is_none()
    {
        resolved_page = Some(PageId(*foreign_page));
        if ownership.is_none() {
            ownership = Some(
                if foreign
                    .iter()
                    .any(|(_, label)| label.contains("another agent"))
                {
                    "other-agent".to_string()
                } else {
                    "user".to_string()
                },
            );
        }
    }
    fields.page_id = resolved_page.map(|page| page.0);
    fields.ownership = ownership;

    if let Some(caller) = &caller {
        let (group_id, title) = group_of(
            state,
            &owner,
            caller,
            info.as_ref().and_then(|info| info.group_id.clone()),
            &call.default_tab_group_id,
        )
        .await;
        fields.group_id = group_id;
        fields.tab_group_title = title;
    }

    stamp_json(&state.server_boot_id, crate::clock::now_epoch_ms(), &fields)
}

/// The stamp for a Playwright `run` result: session-level identity plus the
/// first touched tab that resolves, read after `after_run` has claimed the
/// run's tabs so ownership reflects the claim.
pub(crate) async fn stamp_for_run(
    state: &AppState,
    session_id: &SessionId,
    convo: &ConvoId,
    agent_label: &str,
    touched_tabs: &[i64],
) -> Value {
    let mut fields = StampFields {
        tool: Some("run".to_string()),
        session_id: Some(session_id.as_str().to_string()),
        convo_id: Some(convo.as_str().to_string()),
        agent_label: Some(agent_label.to_string()),
        browser_target: Some("unbound".to_string()),
        ..StampFields::default()
    };
    if let Some(binding) = state.targets.get(session_id).await {
        fields.browser_target = Some("explicit".to_string());
        fields.profile_id = Some(binding.intent.browser_profile_id.as_str().to_string());
        fields.profile_name = Some(binding.intent.name.clone());
        fields.profile_directory = Some(binding.intent.directory.clone());
    }
    let mut resolved: Option<browseros_core::pages::PageInfo> = None;
    let mut seen: BTreeSet<i64> = BTreeSet::new();
    for tab in touched_tabs {
        if !seen.insert(*tab) {
            continue;
        }
        let Some(page_id) = crate::api::mcp::page_naming::page_for_tab(state, *tab).await else {
            continue;
        };
        if let Some(browser) = state.browser.session().await
            && let Some(info) = browser.pages.get_info(page_id).await
        {
            resolved = Some(info);
            break;
        }
    }
    if let Some(info) = &resolved {
        fields.page_id = Some(info.page_id.0);
        if fields.profile_id.is_none() {
            fields.profile_id = info
                .browser_profile_id
                .as_ref()
                .map(|profile| profile.as_str().to_string());
        }
        let (ownership, owner_agent_id, owner_label, owner) =
            ownership_of(state, Some(info.page_id.clone()), Some(convo)).await;
        fields.ownership = ownership;
        fields.owner_agent_id = owner_agent_id;
        fields.owner_label = owner_label;
        let (group_id, title) = group_of(state, &owner, convo, info.group_id.clone(), &None).await;
        fields.group_id = group_id;
        fields.tab_group_title = title;
    } else {
        let (group_id, title) = group_of(state, &None, convo, None, &None).await;
        fields.group_id = group_id;
        fields.tab_group_title = title;
    }
    stamp_json(&state.server_boot_id, crate::clock::now_epoch_ms(), &fields)
}

pub fn apply(context: ToolEffectContext<'_>) -> BoxFuture<'_, anyhow::Result<Option<ToolResult>>> {
    Box::pin(async move {
        let stamp = stamp_for_call(&context.call.state, context.call, context.result).await;
        let mut annotated = context.result.clone();
        match annotated.structured_content.as_mut() {
            Some(Value::Object(structured)) => {
                structured.insert(STAMP_FIELD.to_string(), stamp.clone());
            }
            Some(_) => {}
            None if !annotated.is_error => {
                annotated.structured_content = Some(json!({ "neoStamp": stamp.clone() }));
            }
            None => {}
        }
        // The text line rides only on observation results about a page:
        // those are the observations an agent quotes, and the ones Issue 9
        // is about. A stamp on every result still travels in structured
        // content and `_meta` for programmatic clients.
        let observation_tool = matches!(
            stamp.get("tool").and_then(Value::as_str),
            Some("snapshot" | "read" | "run" | "evaluate_in_page" | "grep")
        );
        if observation_tool && stamp.get("pageId").is_some_and(|page| !page.is_null()) {
            annotated
                .content
                .push(ContentBlock::text(stamp_line(&stamp)));
        }
        Ok(Some(annotated))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use browseros_core::BrowserProfileId;
    use serde_json::json;

    fn fields(session: &str, convo: &str) -> StampFields {
        StampFields {
            tool: Some("snapshot".to_string()),
            session_id: Some(session.to_string()),
            convo_id: Some(convo.to_string()),
            agent_label: Some("Codex".to_string()),
            page_id: Some(9),
            profile_id: Some("eng".to_string()),
            browser_target: Some("explicit".to_string()),
            group_id: Some("G1".to_string()),
            tab_group_title: Some("codex/research".to_string()),
            ownership: Some("mine".to_string()),
            ..StampFields::default()
        }
    }

    #[test]
    fn two_sessions_carry_distinct_stamps() {
        let first = stamp_json("boot-aaaa1111", 100, &fields("s1", "codex-one"));
        let mut other = fields("s2", "cowork-two");
        other.profile_id = Some("ops".to_string());
        other.ownership = Some("other-agent".to_string());
        other.group_id = Some("G2".to_string());
        other.tab_group_title = Some("cowork/thing".to_string());
        let second = stamp_json("boot-aaaa1111", 100, &other);

        assert_eq!(first["sessionId"], "s1");
        assert_eq!(second["sessionId"], "s2");
        assert_eq!(first["convoId"], "codex-one");
        assert_eq!(second["convoId"], "cowork-two");
        assert_eq!(first["profileId"], "eng");
        assert_eq!(first["browserProfileId"], "eng");
        assert_eq!(second["profileId"], "ops");
        assert_eq!(first["ownership"], "mine");
        assert_eq!(second["ownership"], "other-agent");
        assert_ne!(first["groupId"], second["groupId"]);
        assert_ne!(first["tabGroupTitle"], second["tabGroupTitle"]);
        // Same boot, same instant: identity differences above are the stamp.
        assert_eq!(first["serverBootId"], second["serverBootId"]);
    }

    #[test]
    fn a_new_boot_id_is_client_visible_and_stable_within_a_boot() {
        let first = mint_boot_id();
        let second = mint_boot_id();
        assert_ne!(first, second, "each process boot mints a fresh id");
        let boot1 = stamp_json(&first, 100, &fields("s1", "codex-one"));
        let boot1_again = stamp_json(&first, 101, &fields("s1", "codex-one"));
        let boot2 = stamp_json(&second, 102, &fields("s1", "codex-one"));
        assert_eq!(boot1["serverBootId"], boot1_again["serverBootId"]);
        assert_ne!(boot1["serverBootId"], boot2["serverBootId"]);
        let line = stamp_line(&boot2);
        assert!(
            line.starts_with("[browseros-neo server:"),
            "boot must be visible in the text a model reads: {line}"
        );
        assert!(line.contains(&second[..8]), "{line}");
    }

    #[tokio::test]
    async fn the_effect_stamps_mine_other_agent_and_user_pages() -> anyhow::Result<()> {
        use crate::services::sessions::TabGroupColor;

        let call =
            crate::api::mcp::test_support::tool_call("snapshot", json!({ "page": 9 })).await?;
        let identity = call.identity.as_ref().unwrap_or_else(|| unreachable!());
        let caller = identity.ownership_key.clone();
        // Persisted explicit selection: profile resolution without a browser.
        call.state
            .targets
            .set(
                &call.session_id,
                browseros_core::target::TargetIntent {
                    browser_profile_id: BrowserProfileId::from("eng".to_string()),
                    directory: "Synthetic-eng".to_string(),
                    name: "eng".to_string(),
                    window: None,
                },
            )
            .await?;
        call.state
            .sessions
            .ownership()
            .set_tab_group_with_title(
                caller.clone(),
                "G1".to_string(),
                TabGroupColor::Purple,
                "codex/research".to_string(),
            )
            .await;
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

        let result = ToolResult::text("snapshot", Some(json!({ "text": "hi" })));
        let stamp_of = |result: &ToolResult| -> Value {
            result
                .structured_content
                .as_ref()
                .and_then(|structured| structured.get(STAMP_FIELD))
                .cloned()
                .unwrap_or_else(|| unreachable!("stamp missing"))
        };
        async fn apply_stamp<'a>(
            call: &'a crate::api::mcp::dispatch::ToolCall,
            result: &'a ToolResult,
        ) -> anyhow::Result<Option<ToolResult>> {
            super::apply(ToolEffectContext {
                call,
                result,
                cancelled: false,
                duration_ms: 1,
            })
            .await
        }

        // Mine.
        call.state
            .sessions
            .ownership()
            .claim_page(caller.clone(), PageId(9))
            .await;
        let stamped = apply_stamp(&call, &result)
            .await?
            .unwrap_or_else(|| unreachable!());
        let stamp = stamp_of(&stamped);
        assert_eq!(
            stamp["serverBootId"],
            json!(call.state.server_boot_id.to_string())
        );
        assert_eq!(stamp["sessionId"], "s1");
        assert_eq!(stamp["convoId"], "codex-agile-alpaca");
        assert_eq!(stamp["profileId"], "eng");
        assert_eq!(stamp["browserTarget"], "explicit");
        assert_eq!(stamp["groupId"], "G1");
        assert_eq!(stamp["tabGroupTitle"], "codex/research");
        assert_eq!(stamp["ownership"], "mine");
        assert_eq!(stamp["pageId"], 9);
        assert!(stamp["observedAt"].as_i64().is_some_and(|at| at > 0));
        let text = stamped
            .content
            .iter()
            .filter_map(|block| block.as_text())
            .map(|text| text.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("ownership:mine"), "{text}");

        // Another agent's.
        call.state
            .sessions
            .ownership()
            .claim_page(other_session.convo_id().clone(), PageId(9))
            .await;
        let stamped = apply_stamp(&call, &result)
            .await?
            .unwrap_or_else(|| unreachable!());
        let stamp = stamp_of(&stamped);
        assert_eq!(stamp["ownership"], "other-agent");
        assert_eq!(stamp["ownerAgentId"], "other-bright-beaver");
        assert_eq!(stamp["ownerLabel"], "Cowork");

        // The user's (no claim).
        call.state
            .sessions
            .ownership()
            .remove_page(&PageId(9))
            .await;
        let stamped = apply_stamp(&call, &result)
            .await?
            .unwrap_or_else(|| unreachable!());
        let stamp = stamp_of(&stamped);
        assert_eq!(stamp["ownership"], "user");
        assert_eq!(stamp["ownerAgentId"], Value::Null);
        Ok(())
    }
}
