use crate::{
    AppState,
    api::mcp::test_support::{pipeline_behavior, tool_call_with_behavior},
    config::Behavior,
    ids::{DispatchId, SessionId},
    services::page_hold::{HoldPhase, PageHoldService},
};
use browseros_core::PageId;
use serde_json::json;
use std::sync::Arc;

fn behavior_with_overlay() -> Behavior {
    Behavior {
        working_overlay: true,
        ..pipeline_behavior()
    }
}

async fn state_with_overlay() -> anyhow::Result<AppState> {
    let call = tool_call_with_behavior(
        "act",
        json!({ "page": 1, "kind": "click", "ref": "e1" }),
        behavior_with_overlay(),
    )
    .await?;
    Ok(call.state)
}

fn owner() -> SessionId {
    SessionId::new("s1")
}

fn page_hold(state: &AppState) -> &Arc<PageHoldService> {
    &state.page_hold
}

#[tokio::test]
async fn the_rollout_switch_and_the_setting_both_gate_the_overlay() -> anyhow::Result<()> {
    let off = tool_call_with_behavior(
        "act",
        json!({ "page": 1, "kind": "click", "ref": "e1" }),
        Behavior {
            working_overlay: false,
            ..Behavior::default()
        },
    )
    .await?;
    assert!(!off.state.page_hold.enabled());

    let state = state_with_overlay().await?;
    assert!(page_hold(&state).enabled());
    state
        .agent_settings
        .update(crate::services::agent_settings::AgentSettingsUpdate {
            working_overlay_enabled: Some(false),
            ..Default::default()
        })
        .await?;
    assert!(!page_hold(&state).enabled());
    Ok(())
}

#[tokio::test]
async fn a_finished_session_lets_go_of_only_its_own_pages() -> anyhow::Result<()> {
    let state = state_with_overlay().await?;
    let other = SessionId::new("s2");
    page_hold(&state)
        .seed(PageId(5), &owner(), HoldPhase::Working, &[])
        .await;
    page_hold(&state)
        .seed(PageId(7), &other, HoldPhase::Between, &[])
        .await;

    page_hold(&state).finish_session(&owner()).await;

    assert_eq!(page_hold(&state).phase(&PageId(5)).await, None);
    assert_eq!(
        page_hold(&state).phase(&PageId(7)).await,
        Some(HoldPhase::Between)
    );
    Ok(())
}

async fn second_session(state: &AppState) -> Arc<crate::services::sessions::Session> {
    let session = crate::services::sessions::Session::new(
        SessionId::new("s2"),
        crate::identity::ClientIdentity::Ephemeral {
            slug: "claude".to_string(),
            label: "Claude".to_string(),
        },
        crate::identity::ConversationIdentity::new("claude", "brave-bison".to_string()),
        "Claude".to_string(),
        tokio::time::Instant::now(),
    );
    state.sessions.insert_for_testing(session.clone()).await;
    session
}

#[tokio::test]
async fn turning_the_overlay_off_drops_working_and_between_action_holds() -> anyhow::Result<()> {
    let state = state_with_overlay().await?;
    page_hold(&state)
        .seed(PageId(10), &owner(), HoldPhase::Working, &[])
        .await;
    page_hold(&state)
        .seed(PageId(11), &owner(), HoldPhase::Between, &[])
        .await;

    state
        .agent_settings
        .update(crate::services::agent_settings::AgentSettingsUpdate {
            working_overlay_enabled: Some(false),
            ..Default::default()
        })
        .await?;
    page_hold(&state).tick_for_test().await;

    assert_eq!(page_hold(&state).phase(&PageId(10)).await, None);
    assert_eq!(page_hold(&state).phase(&PageId(11)).await, None);
    Ok(())
}

#[tokio::test]
async fn a_finished_call_lets_go_of_every_page_it_held() -> anyhow::Result<()> {
    let state = state_with_overlay().await?;
    let script = DispatchId::new();
    let other = DispatchId::new();
    page_hold(&state)
        .seed(
            PageId(12),
            &owner(),
            HoldPhase::Working,
            std::slice::from_ref(&script),
        )
        .await;
    page_hold(&state)
        .seed(
            PageId(13),
            &owner(),
            HoldPhase::Working,
            &[script.clone(), other.clone()],
        )
        .await;

    let released = page_hold(&state).release_for_test(&script).await;

    assert_eq!(released, vec![PageId(12)]);
    assert_eq!(
        page_hold(&state).phase(&PageId(12)).await,
        Some(HoldPhase::Between)
    );
    assert_eq!(
        page_hold(&state).phase(&PageId(13)).await,
        Some(HoldPhase::Working),
        "another call still acts on it"
    );
    Ok(())
}

#[tokio::test]
async fn a_finishing_agent_leaves_a_page_another_agent_is_acting_on() -> anyhow::Result<()> {
    let state = state_with_overlay().await?;
    let second = second_session(&state).await;
    let page = PageId(14);
    page_hold(&state)
        .seed(page.clone(), &owner(), HoldPhase::Working, &[])
        .await;
    page_hold(&state)
        .seed_call(&page, &DispatchId::new(), second.id())
        .await;

    page_hold(&state).finish_session(&owner()).await;

    assert_eq!(
        page_hold(&state).phase(&page).await,
        Some(HoldPhase::Working)
    );
    Ok(())
}

#[tokio::test]
async fn sdk_input_uses_the_desktop_overlay_preference() -> anyhow::Result<()> {
    let call = tool_call_with_behavior(
        "act",
        json!({ "page": 1, "kind": "click", "ref": "e1" }),
        Behavior::default(),
    )
    .await?;
    assert!(call.state.page_hold.enabled());
    Ok(())
}
