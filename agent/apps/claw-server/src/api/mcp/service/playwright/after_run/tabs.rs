//! Projects the SDK's task holders into host ownership, cockpit activity and tab groups.
//! The SDK is authoritative. Its implicit host task is absent from run metadata, so a
//! read-only, unbound census supplies holders even when the agent returned no task touches.

use std::{collections::HashSet, time::Duration};

use browseros_core::TabId;
use serde::Deserialize;
use serde_json::{Value, json};

use super::super::{super::StartedSession, events::RunEvents};
use crate::{
    AppState,
    services::neo::{RunCall, RunOperation, RunStatus, TaskKey},
};

const CENSUS_CODE: &str = "return context.pages().map(p => ({ tabId: p.tabId, taskId: p.taskId }))";
const CENSUS_WAIT: Duration = Duration::from_secs(5);

/// Current holders, rather than historical task touches from the SDK's tabs API.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CensusTab {
    tab_id: i64,
    task_id: Option<TaskKey>,
}

/// Only the session's current task holders are eligible for reconciliation.
fn plan_claims(census: &[CensusTab], tasks: &[TaskKey], mut seen: HashSet<i64>) -> Vec<i64> {
    let tasks: HashSet<_> = tasks.iter().collect();
    census
        .iter()
        .filter(|tab| {
            tab.task_id
                .as_ref()
                .is_some_and(|task| tasks.contains(task))
        })
        .filter_map(|tab| seen.insert(tab.tab_id).then_some(tab.tab_id))
        .collect()
}

/// Without a live open event, only a successful opener in the trace can
/// backdate the claim to include the tab's first recorder checkpoint.
fn claim_start(tab_id: i64, operations: &[RunOperation], run_started_at: i64, now: i64) -> i64 {
    operations
        .iter()
        .filter(|operation| operation.opened_tab() == Some(tab_id))
        .map(|operation| operation.started_at)
        .min()
        .map_or(now, |started_at| started_at.max(run_started_at).min(now))
}

pub(in crate::api::mcp::service::playwright) async fn apply(
    state: &AppState,
    started: &StartedSession,
    operations: &[RunOperation],
    events: &RunEvents,
) -> Vec<String> {
    let cancel = started.session.child_token();
    let census = tokio::select! {
        biased;
        () = cancel.cancelled() => return Vec::new(),
        census = tokio::time::timeout(CENSUS_WAIT, census(state, started)) => census,
    };
    let census = match census {
        Ok(Ok(census)) => census,
        _ => {
            tracing::warn!("SDK tab ownership census failed");
            return vec!["note: tab ownership could not be refreshed; it will be retried after the next run.".to_owned()];
        }
    };
    let now = crate::clock::now_epoch_ms();
    let held = census
        .into_iter()
        .map(|tab| {
            (
                TabId(tab),
                claim_start(tab, operations, events.started_at, now),
            )
        })
        .collect();
    events.reconcile(held).await;
    Vec::new()
}

async fn census(state: &AppState, started: &StartedSession) -> Result<Vec<i64>, ()> {
    // Cleanup can confirm a close after the SDK took its snapshot. Filter
    // scratch tabs before releasing the snapshot or queuing any claims.
    let _snapshot = started.session.script_census.read().await;
    let outcome = state
        .neo
        .run(RunCall {
            host: None,
            args: json!({"code": CENSUS_CODE, "timeout": 4_000})
                .as_object()
                .cloned()
                .unwrap_or_default(),
            task: None,
            host_data: Value::Null,
            // The host's own census of tabs, not an agent's script.
            withheld: browseros_core::WithheldFeatures::none(),
            target: neo_server::hosted::RunTarget::Unbound,
        })
        .await
        .map_err(|_| ())?;
    if outcome.status != RunStatus::Ok || outcome.reply.is_error.unwrap_or(false) {
        return Err(());
    }
    let value = outcome
        .reply
        .structured_content
        .and_then(|mut content| content.get_mut("value").map(Value::take))
        .ok_or(())?;
    let tabs: Vec<CensusTab> = serde_json::from_value(value).map_err(|_| ())?;
    let tasks = state.neo.session_tasks(started.session.convo_id());
    Ok(plan_claims(&tabs, &tasks, started.session.replay_tabs()))
}

#[cfg(test)]
mod tests {
    use super::super::super::events::group_new_claim;
    use super::*;
    use crate::api::mcp::test_support::{
        ProfileConnection, current_session, desktop_playwright_call,
    };
    use crate::ids::ConvoId;
    use browseros_core::target::BrowserView;

    #[test]
    fn first_claim_uses_only_proven_creation_within_the_host_run() -> anyhow::Result<()> {
        let operation = |name: &str, outcome: &str, tab_id: i64, started_at: i64| {
            json!({
                "id": format!("{name}:{tab_id}:{started_at}"),
                "name": name,
                "outcome": outcome,
                "page": {"tabId": tab_id},
                "startedAt": started_at,
                "effect": "write",
                "delivery": "done"
            })
        };
        let first = operation("context.newPage", "ok", 1, 120);
        let second = operation("task.newPage", "ok", 2, 180);
        let cases = [
            ("created in this run", 1, vec![first.clone()], 120),
            (
                "each tab keeps its own creation",
                2,
                vec![first.clone(), second],
                180,
            ),
            (
                "failed open",
                1,
                vec![operation("context.newPage", "error", 1, 120)],
                300,
            ),
            (
                "cancelled open",
                1,
                vec![operation("context.newPage", "cancelled", 1, 120)],
                300,
            ),
            (
                "future outcome",
                1,
                vec![operation("context.newPage", "future_outcome", 1, 120)],
                300,
            ),
            (
                "existing tab result",
                1,
                vec![operation("page.goto", "ok", 1, 120)],
                300,
            ),
            ("no creation proof", 1, vec![], 300),
            ("another tab was created", 2, vec![first.clone()], 300),
            (
                "start predates this run",
                1,
                vec![operation("context.newPage", "ok", 1, 90)],
                100,
            ),
            (
                "start follows now",
                1,
                vec![operation("context.newPage", "ok", 1, 400)],
                300,
            ),
            (
                "nested task and context opens keep the earliest start",
                1,
                vec![first, operation("task.newPage", "ok", 1, 110)],
                110,
            ),
            (
                "an input tab is not creation proof",
                1,
                vec![json!({
                    "id": "run:1",
                    "name": "context.newPage",
                    "outcome": "ok",
                    "tabId": 1,
                    "startedAt": 120,
                    "effect": "write",
                    "delivery": "done"
                })],
                300,
            ),
        ];
        for (label, tab_id, records, expected) in cases {
            let operations = records
                .into_iter()
                .map(serde_json::from_value)
                .collect::<Result<Vec<RunOperation>, _>>()?;
            assert_eq!(
                claim_start(tab_id, &operations, 100, 300),
                expected,
                "{label}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn explicit_placement_during_first_group_handoff_survives() -> anyhow::Result<()> {
        let transport = ProfileConnection::new();
        let browser = current_session(transport.clone());
        let page = browser.pages.list().await?.remove(0);
        let mut call = desktop_playwright_call("tab_groups", json!({})).await?;
        call.browser_session = Some(browser.clone());
        call.view = Some(BrowserView::unbound(browser.clone(), None));
        let convo = call
            .identity
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("session identity missing"))?
            .ownership_key
            .clone();
        let ownership = call.state.sessions.ownership();
        let operation_lock = ownership.group_operation_lock(&convo).await;
        let guard = operation_lock.lock().await;
        let waiting_call = call.clone();
        let waiting_browser = browser.clone();
        let waiting_page = page.clone();
        let work = tokio::spawn(async move {
            group_new_claim(&waiting_call, &waiting_browser, &waiting_page, None).await;
        });
        tokio::time::timeout(Duration::from_secs(2), async {
            while !call
                .created_page_snapshots
                .lock()
                .await
                .contains_key(&page.page_id.0)
            {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        let explicit = BrowserView::unbound(browser, None)
            .cdp(
                "Browser.createTabGroup",
                json!({"tabIds": [page.tab_id.0], "title": "agent placement"}),
                None,
            )
            .await?;
        drop(guard);
        tokio::time::timeout(Duration::from_secs(2), work).await??;
        let groups = transport.groups.lock().unwrap_or_else(|p| p.into_inner());
        assert_eq!(
            groups.len(),
            1,
            "the host created another group after explicit placement"
        );
        assert_eq!(groups[0]["groupId"], explicit["group"]["groupId"]);
        assert_eq!(groups[0]["tabIds"], json!([page.tab_id.0]));
        assert_eq!(groups[0]["title"], "agent placement");
        Ok(())
    }

    #[test]
    fn claims_only_the_sessions_holders_including_its_implicit_host_task() {
        let host = TaskKey::for_session(&ConvoId::new("host"));
        let explicit = TaskKey::for_session(&ConvoId::new("explicit"));
        let other = TaskKey::for_session(&ConvoId::new("other"));
        let census = vec![
            CensusTab {
                tab_id: 1,
                task_id: Some(host.clone()),
            },
            CensusTab {
                tab_id: 2,
                task_id: Some(explicit.clone()),
            },
            CensusTab {
                tab_id: 3,
                task_id: None,
            },
            CensusTab {
                tab_id: 4,
                task_id: Some(other),
            },
        ];
        assert_eq!(
            plan_claims(&census, &[host, explicit], HashSet::new()),
            vec![1, 2]
        );
    }

    #[test]
    fn repeated_census_rows_and_existing_claims_never_schedule_regrouping() {
        let host = TaskKey::for_session(&ConvoId::new("host"));
        let census = vec![
            CensusTab {
                tab_id: 1,
                task_id: Some(host.clone()),
            },
            CensusTab {
                tab_id: 2,
                task_id: Some(host.clone()),
            },
            CensusTab {
                tab_id: 2,
                task_id: Some(host.clone()),
            },
        ];
        assert_eq!(
            plan_claims(&census, std::slice::from_ref(&host), HashSet::from([1])),
            vec![2]
        );
        assert!(plan_claims(&census, &[host], HashSet::from([1, 2])).is_empty());
    }

    #[test]
    fn closed_or_unobserved_tasks_do_not_claim_tabs() {
        let task = TaskKey::for_session(&ConvoId::new("closed"));
        let census = vec![CensusTab {
            tab_id: 1,
            task_id: Some(task),
        }];
        assert!(plan_claims(&census, &[], HashSet::new()).is_empty());
    }
}

#[cfg(test)]
mod live;
