//! Hold the SDK reply until the cockpit, audit store and native browser have
//! observed the name. Only then let the outcome and tab census reconcile.

use std::{
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use browseros_core::{BrowserView, TabId};
use neo_server::hosted::HostHandler;
use rmcp::model::CallToolResult;
use serde_json::json;
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinHandle,
    time::timeout,
};
use tokio_util::sync::CancellationToken;

use super::super::super::run;
use super::{
    RunOutcome, RunStatus, StartedSession, TaskTouchKind,
    tests::{fixture, outcome, task},
};
use crate::{
    AppState,
    api::mcp::{
        service::ClawMcpService,
        test_support::{ProfileConnection, current_session},
    },
    config::TabGrouping,
    services::neo::TestRun,
};

const WAIT: Duration = Duration::from_secs(3);
const TAB: TabId = TabId(104);

struct LiveRun {
    state: AppState,
    started: StartedSession,
    peer: Arc<ProfileConnection>,
    host: Arc<dyn HostHandler>,
    reply: oneshot::Sender<RunOutcome>,
    requests: mpsc::UnboundedReceiver<TestRun>,
    result: JoinHandle<CallToolResult>,
}

fn title_writes(peer: &ProfileConnection) -> Vec<String> {
    peer.calls
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .iter()
        .filter(|(method, _)| {
            matches!(
                method.as_str(),
                "Browser.createTabGroup" | "Browser.updateTabGroup"
            )
        })
        .filter_map(|(_, params)| params["title"].as_str().map(str::to_owned))
        .collect()
}

impl LiveRun {
    async fn start(grouping: TabGrouping) -> anyhow::Result<Self> {
        let (mut state, started) = fixture(grouping).await?;
        let peer = ProfileConnection::new().with_default_profile();
        let browser = current_session(peer.clone());
        browser.pages.list().await?;
        state.browser.set_session_for_testing(browser).await;
        let mut requests = state.neo.intercept_runs();
        let service = ClawMcpService::new(state.clone());
        let session = started.clone();
        let result = tokio::spawn(async move {
            run::call(
                &service,
                &session,
                Default::default(),
                CancellationToken::new(),
            )
            .await
        });
        let (call, reply) = timeout(WAIT, requests.recv())
            .await?
            .ok_or_else(|| anyhow::anyhow!("missing script"))?;
        Ok(Self {
            state,
            started,
            peer,
            host: call.host.ok_or_else(|| anyhow::anyhow!("missing host"))?,
            reply,
            requests,
            result,
        })
    }

    async fn assert_live(&self, name: &str, group_title: &str) -> anyhow::Result<()> {
        timeout(WAIT, async {
            loop {
                let rows = self.state.cockpit.list(&Default::default()).await?;
                let [row] = rows.as_slice() else {
                    anyhow::bail!("expected one live session")
                };
                {
                    let groups = self.peer.groups.lock().unwrap_or_else(|p| p.into_inner());
                    if row.task.task_summary.as_deref() == Some(name)
                        && groups
                            .first()
                            .is_some_and(|group| group["title"] == group_title)
                    {
                        assert_eq!(groups.len(), 1);
                        assert_eq!(groups[0]["groupId"], "G1");
                        assert_eq!(row.name, name);
                        assert_eq!(row.task.dispatch_count, 0);
                        return Ok::<_, anyhow::Error>(());
                    }
                }
                tokio::task::yield_now().await;
            }
        })
        .await??;
        assert_eq!(self.started.session.label().await, name);
        assert!(!self.result.is_finished());
        Ok(())
    }

    async fn finish(mut self, script: RunOutcome) -> anyhow::Result<CallToolResult> {
        let titles = title_writes(&self.peer);
        let label = self.started.session.label().await;
        assert!(self.reply.send(script).is_ok());
        let (call, reply) = timeout(WAIT, self.requests.recv())
            .await?
            .ok_or_else(|| anyhow::anyhow!("missing census"))?;
        assert!(call.host.is_none());
        let mut census = outcome(RunStatus::Ok, vec![]);
        census.reply.structured_content = Some(json!({"value":[]}));
        assert!(reply.send(census).is_ok());
        let result = timeout(WAIT, self.result).await??;
        let id = self.started.session.id().as_str();
        self.state.audit_worker.flush_session(id).await?;
        let stored = self
            .state
            .audit_log
            .get_task_summary(id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("missing task summary"))?;
        assert_eq!(self.started.session.label().await, label);
        if label == self.started.session.generated_label() {
            assert!(stored.task_summary.is_none());
        } else {
            assert_eq!(stored.task_summary.as_deref(), Some(label.as_str()));
            assert_eq!(stored.title, label);
        }
        assert_eq!(
            title_writes(&self.peer),
            titles,
            "reconciliation must not retitle again"
        );
        Ok(result)
    }
}

#[tokio::test]
async fn name_before_open_never_writes_a_generated_title() -> anyhow::Result<()> {
    let live = LiveRun::start(TabGrouping::Automatic).await?;
    // A later target change must not redirect this run's name to another profile.
    live.state
        .targets
        .set(
            live.started.session.id(),
            ProfileConnection::binding("eng", 1, 1).intent,
        )
        .await?;
    live.host.task_created_with_name(Some("Price Check!"));
    live.host.tab_opened(TAB);
    timeout(WAIT, live.peer.group_created.notified()).await?;
    live.assert_live("price-check", "codex/price-check").await?;
    assert_eq!(title_writes(&live.peer), ["codex/price-check"]);
    let result = live
        .finish(outcome(
            RunStatus::Ok,
            vec![task(TaskTouchKind::Created, Some("Price Check!"))?],
        ))
        .await?;
    assert!(!format!("{result:?}").contains("Tip:"));
    Ok(())
}

#[tokio::test]
async fn queued_name_survives_a_script_finishing_during_group_creation() -> anyhow::Result<()> {
    let live = LiveRun::start(TabGrouping::Automatic).await?;
    let peer = live.peer.clone();
    peer.pause_group_create.store(true, Ordering::SeqCst);
    live.host.tab_opened(TAB);
    timeout(WAIT, peer.group_create_entered.notified()).await?;
    live.host.task_created_with_name(Some("Price Check!"));
    // The outcome must neither block on the in-flight create nor spend a tip.
    let result = live
        .finish(outcome(
            RunStatus::Ok,
            vec![task(TaskTouchKind::Created, Some("Price Check!"))?],
        ))
        .await?;
    assert!(!format!("{result:?}").contains("Tip:"));
    peer.group_create_release.notify_one();
    timeout(WAIT, async {
        while title_writes(&peer).len() < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    assert_eq!(
        title_writes(&peer),
        ["codex/agile-alpaca", "codex/price-check"]
    );
    Ok(())
}

#[tokio::test]
async fn first_usable_name_retitles_in_place_and_survives_failure() -> anyhow::Result<()> {
    let live = LiveRun::start(TabGrouping::Automatic).await?;
    live.host.tab_opened(TAB);
    timeout(WAIT, live.peer.group_created.notified()).await?;
    assert_eq!(title_writes(&live.peer), ["codex/agile-alpaca"]);
    live.host.task_created_with_name(None);
    live.host.task_created_with_name(Some("!!!"));
    live.host.task_created_with_name(Some("Price Check!"));
    live.host.task_created_with_name(Some("Later"));
    live.assert_live("price-check", "codex/price-check").await?;
    assert_eq!(
        title_writes(&live.peer),
        ["codex/agile-alpaca", "codex/price-check"]
    );
    live.finish(outcome(
        RunStatus::Error,
        vec![
            task(TaskTouchKind::Created, None)?,
            task(TaskTouchKind::Created, Some("!!!"))?,
            task(TaskTouchKind::Created, Some("Price Check!"))?,
            task(TaskTouchKind::Created, Some("Later"))?,
        ],
    ))
    .await?;
    Ok(())
}

#[tokio::test]
async fn explicit_group_keeps_its_title_when_the_card_is_named() -> anyhow::Result<()> {
    let live = LiveRun::start(TabGrouping::Explicit).await?;
    let browser = live
        .state
        .browser
        .session()
        .await
        .ok_or_else(|| anyhow::anyhow!("missing browser"))?;
    BrowserView::unbound(browser, None)
        .cdp(
            "Browser.createTabGroup",
            json!({"tabIds":[TAB.0],"title":"Agent choice"}),
            None,
        )
        .await?;
    live.host.tab_opened(TAB);
    live.host.task_created_with_name(Some("Price Check!"));
    live.host.task_created_with_name(Some("Later"));
    live.assert_live("price-check", "Agent choice").await?;
    assert_eq!(title_writes(&live.peer), ["Agent choice"]);
    live.finish(outcome(
        RunStatus::Ok,
        // A close replaces the creation in the final task list. History must
        // still show the same first name as the live row.
        vec![
            task(TaskTouchKind::Closed, Some("Price Check!"))?,
            task(TaskTouchKind::Created, Some("Later"))?,
        ],
    ))
    .await?;
    Ok(())
}

#[tokio::test]
async fn unnamed_creation_and_fetch_keep_the_generated_title_and_tip() -> anyhow::Result<()> {
    let live = LiveRun::start(TabGrouping::Automatic).await?;
    live.host.task_created_with_name(None);
    live.host.task_created_with_name(Some("!!!"));
    live.host.tab_opened(TAB);
    timeout(WAIT, live.peer.group_created.notified()).await?;
    assert_eq!(title_writes(&live.peer), ["codex/agile-alpaca"]);
    let result = live
        .finish(outcome(
            RunStatus::Ok,
            vec![
                task(TaskTouchKind::Created, None)?,
                task(TaskTouchKind::Created, Some("!!!"))?,
                task(TaskTouchKind::Fetched, Some("Other"))?,
            ],
        ))
        .await?;
    assert!(format!("{result:?}").contains("Tip:"));
    Ok(())
}
