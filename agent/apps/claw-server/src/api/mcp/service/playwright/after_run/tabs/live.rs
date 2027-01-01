//! Hold the engine and native browser independently. A successful run reply is
//! insufficient evidence that a tab was owned while the script was running.

use super::super::super::{
    host::{FlowRun, RunHost},
    run,
};
use super::*;
use crate::{
    api::mcp::{
        service::ClawMcpService,
        test_support::{ProfileConnection, current_session, tool_call_with_behavior},
    },
    config::{Behavior, TabGrouping},
    db::entities::session_tabs,
    identity::{ClientIdentity, ConversationIdentity},
    ids::{ConvoId, SessionId},
    services::{
        cockpit::LiveActivityState,
        flow::compose::Mode,
        neo::{Effects, RunOutcome, TaskKey, TestRun},
        sessions::Session,
    },
};
use browseros_core::BrowserSession;
use neo_server::hosted::HostHandler;
use rmcp::model::CallToolResult;
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, atomic::Ordering},
};
use tokio::{sync::mpsc, time::timeout};
use tokio_util::sync::CancellationToken;

const WAIT: Duration = Duration::from_secs(3);

struct Fixture {
    service: Arc<ClawMcpService>,
    started: StartedSession,
    peer: Arc<ProfileConnection>,
    browser: Arc<BrowserSession>,
    requests: mpsc::UnboundedReceiver<TestRun>,
}

impl Fixture {
    async fn new(tab_grouping: TabGrouping) -> anyhow::Result<Self> {
        let call = tool_call_with_behavior(
            "run",
            json!({}),
            Behavior {
                tab_grouping,
                ..Behavior::default()
            },
        )
        .await?;
        let id = call
            .identity
            .ok_or_else(|| anyhow::anyhow!("missing identity"))?;
        let started = StartedSession {
            session: id.session,
            agent_label: id.agent_label,
        };
        let mut state = call.state;
        let requests = state.neo.intercept_runs();
        let peer = ProfileConnection::new();
        // 101 and 103 share a window. 102 belongs to the user.
        peer.tabs.lock().unwrap_or_else(|p| p.into_inner())[2]["windowId"] = json!(1);
        let browser = current_session(peer.clone());
        browser.pages.list().await?;
        state.browser.set_session_for_testing(browser.clone()).await;
        state
            .audit_log
            .record_session_start(
                "s1",
                started.session.convo_id().as_str(),
                "codex",
                "Codex",
                "Codex",
                "test",
            )
            .await?;
        Ok(Self {
            service: Arc::new(ClawMcpService::new(state)),
            started,
            peer,
            browser,
            requests,
        })
    }

    fn host(&self, flow: Option<FlowRun>) -> RunHost {
        RunHost::new(
            self.service.page_actions(),
            &self.started,
            CancellationToken::new(),
            flow,
            100,
        )
    }

    fn run(&self, cancel: CancellationToken) -> tokio::task::JoinHandle<CallToolResult> {
        let service = self.service.clone();
        let started = self.started.clone();
        tokio::spawn(async move { run::call(&service, &started, Default::default(), cancel).await })
    }

    async fn request(&mut self) -> anyhow::Result<TestRun> {
        timeout(WAIT, self.requests.recv())
            .await?
            .ok_or_else(|| anyhow::anyhow!("missing SDK call"))
    }

    fn writes(&self) -> Vec<(String, Value)> {
        self.peer
            .calls
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .filter(|(method, _)| {
                matches!(
                    method.as_str(),
                    "Browser.createTabGroup" | "Browser.addTabsToGroup"
                )
            })
            .cloned()
            .collect()
    }

    async fn intervals(&self) -> anyhow::Result<Vec<session_tabs::Model>> {
        let ledger = &self.service.state.session_tabs;
        ledger.drain_writes().await;
        Ok(ledger
            .list_open_session_tabs(&[self.started.session.id().as_str().to_owned()])
            .await?)
    }

    async fn activity(&self) -> Vec<(i64, usize)> {
        let mut counts: Vec<_> = self
            .service
            .state
            .tab_activity
            .snapshot(Some(&self.browser))
            .await
            .into_iter()
            .map(|row| (row.tab_id, row.tool_count))
            .collect();
        counts.sort_unstable();
        counts
    }
}

async fn finish(host: &RunHost, held: &[i64]) -> anyhow::Result<()> {
    timeout(WAIT, async {
        host.events
            .reconcile(held.iter().map(|id| (TabId(*id), 300)).collect())
            .await;
        host.events.drained().await;
    })
    .await?;
    Ok(())
}

fn outcome(status: RunStatus, value: Value) -> RunOutcome {
    let mut reply = CallToolResult::success(Vec::new());
    reply.structured_content = Some(json!({"value": value}));
    RunOutcome {
        reply,
        status,
        run_id: "synthetic".into(),
        effects: Effects::Done,
        tasks: vec![],
        pictures: None,
        page_states: Default::default(),
    }
}

#[tokio::test]
async fn opens_are_grouped_in_order_before_return_and_counted_once() -> anyhow::Result<()> {
    let mut f = Fixture::new(TabGrouping::Automatic).await?;
    let result = f.run(CancellationToken::new());
    let (call, reply) = f.request().await?;
    let host = call
        .host
        .ok_or_else(|| anyhow::anyhow!("missing run host"))?;
    host.tab_opened(TabId(103));
    host.tab_opened(TabId(101));
    timeout(WAIT, async {
        while f.writes().len() < 2 {
            f.peer.group_created.notified().await;
        }
    })
    .await?;
    assert!(!result.is_finished());
    let writes = f.writes();
    assert_eq!(
        writes[0],
        (
            "Browser.createTabGroup".into(),
            json!({"title":"codex/agile-alpaca", "tabIds":[103]})
        )
    );
    assert_eq!(
        writes[1],
        (
            "Browser.addTabsToGroup".into(),
            json!({"groupId":"G1", "tabIds":[101]})
        )
    );
    assert_eq!(
        f.service
            .state
            .sessions
            .ownership()
            .owned_pages(f.started.session.convo_id())
            .await
            .len(),
        2
    );
    let before = f.intervals().await?;
    assert_eq!(before.len(), 2);
    assert!(reply.send(outcome(RunStatus::Ok, Value::Null)).is_ok());
    let (census, reply) = f.request().await?;
    assert!(census.host.is_none());
    assert!(
        reply
            .send(outcome(
                RunStatus::Ok,
                json!([
                    {"tabId":101,"taskId":call.task}, {"tabId":103,"taskId":call.task},
                    {"tabId":101,"taskId":call.task}, {"tabId":102,"taskId":null}
                ])
            ))
            .is_ok()
    );
    assert!(!timeout(WAIT, result).await??.is_error.unwrap_or(false));
    assert_eq!(f.intervals().await?, before);
    assert_eq!(f.activity().await, [(101, 1), (103, 1)]);
    assert_eq!(f.writes(), writes);
    Ok(())
}

#[tokio::test]
async fn stalled_create_does_not_hold_the_script_reply() -> anyhow::Result<()> {
    let mut f = Fixture::new(TabGrouping::Automatic).await?;
    f.peer.pause_group_create.store(true, Ordering::SeqCst);
    let result = f.run(CancellationToken::new());
    let (call, reply) = f.request().await?;
    let host = call.host.ok_or_else(|| anyhow::anyhow!("missing host"))?;
    host.tab_opened(TabId(101));
    timeout(WAIT, f.peer.group_create_entered.notified()).await?;
    host.tab_opened(TabId(103));
    assert!(reply.send(outcome(RunStatus::Ok, Value::Null)).is_ok());
    let (_, reply) = f.request().await?;
    assert!(
        reply
            .send(outcome(
                RunStatus::Ok,
                json!([{"tabId":101,"taskId":call.task},{"tabId":103,"taskId":call.task}])
            ))
            .is_ok()
    );
    assert!(!timeout(WAIT, result).await??.is_error.unwrap_or(false));
    f.peer.group_create_release.notify_one();
    timeout(WAIT, async {
        while f.writes().len() < 2 {
            f.peer.group_created.notified().await;
        }
    })
    .await?;
    assert_eq!(f.activity().await, [(101, 1), (103, 1)]);
    Ok(())
}

#[tokio::test]
async fn census_timeout_keeps_the_open_on_the_live_row() -> anyhow::Result<()> {
    let mut f = Fixture::new(TabGrouping::Automatic).await?;
    let result = f.run(CancellationToken::new());
    let (call, reply) = f.request().await?;
    call.host
        .ok_or_else(|| anyhow::anyhow!("missing host"))?
        .tab_opened(TabId(101));
    assert!(reply.send(outcome(RunStatus::Ok, Value::Null)).is_ok());
    let (census, pending) = f.request().await?;
    assert_eq!(census.args["timeout"], 4000);
    timeout(WAIT, f.peer.group_created.notified()).await?;
    tokio::time::pause();
    tokio::time::advance(CENSUS_WAIT).await;
    tokio::time::resume();
    let result = timeout(WAIT, result).await??;
    assert!(pending.is_closed());
    assert!(format!("{result:?}").contains("after the next run"));
    let rows = f.service.state.cockpit.list(&Default::default()).await?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].live.state, LiveActivityState::Active);
    let tabs = &rows[0].live.browser_tabs;
    assert_eq!(tabs.len(), 1);
    assert_eq!((tabs[0].browser_tab_id, tabs[0].tool_count), (101, 1));
    Ok(())
}

#[tokio::test]
async fn failed_or_cancelled_scripts_keep_their_opens() -> anyhow::Result<()> {
    for status in [RunStatus::Error, RunStatus::Timeout, RunStatus::Cancelled] {
        let mut f = Fixture::new(TabGrouping::Automatic).await?;
        let cancel = CancellationToken::new();
        let result = f.run(cancel.clone());
        let (call, reply) = f.request().await?;
        call.host
            .ok_or_else(|| anyhow::anyhow!("missing host"))?
            .tab_opened(TabId(101));
        if status == RunStatus::Cancelled {
            // Drop the host waiter before the SDK supplies any outcome or census.
            cancel.cancel();
        } else {
            assert!(reply.send(outcome(status, Value::Null)).is_ok());
            let (_, census) = f.request().await?;
            assert!(census.send(outcome(RunStatus::Ok, json!([]))).is_ok());
        }
        timeout(WAIT, result).await??;
        timeout(WAIT, f.peer.group_created.notified()).await?;
        assert_eq!(f.intervals().await?.len(), 1);
        assert_eq!(f.activity().await, [(101, 1)]);
    }
    Ok(())
}

#[tokio::test]
async fn overlapping_runs_claim_each_tab_once_even_if_a_census_wins() -> anyhow::Result<()> {
    let f = Fixture::new(TabGrouping::Automatic).await?;
    let a = f.host(None);
    let b = f.host(None);
    let ownership = f.service.state.sessions.ownership();
    let lock = ownership
        .group_operation_lock(f.started.session.convo_id())
        .await;
    let guard = lock.lock().await;
    // The census queues for the lock first. Both callbacks publish their
    // creation times before the census can claim either page.
    timeout(
        WAIT,
        a.events
            .reconcile(vec![(TabId(101), 300), (TabId(103), 300)]),
    )
    .await?;
    b.tab_opened(TabId(101));
    b.tab_opened(TabId(103));
    drop(guard);
    finish(&b, &[101, 103]).await?;
    timeout(WAIT, a.events.drained()).await?;
    let claims = f.intervals().await?;
    assert_eq!(claims.len(), 2);
    assert!(claims.iter().all(|claim| claim.claimed_at == 100));
    assert_eq!(f.activity().await, [(101, 2), (103, 2)]);
    assert_eq!(f.writes().len(), 2);
    assert_eq!(f.writes()[0].0, "Browser.createTabGroup");
    assert_eq!(f.writes()[1].0, "Browser.addTabsToGroup");
    Ok(())
}

#[tokio::test]
async fn event_refresh_finds_a_new_tab_and_uses_its_current_profile_title() -> anyhow::Result<()> {
    let f = Fixture::new(TabGrouping::Automatic).await?;
    let host = f.host(None);
    f.peer.clone().with_default_profile();
    assert!(f.browser.pages.get_info_by_tab(TabId(104)).await.is_none());
    f.service
        .state
        .sessions
        .ownership()
        .set_desired_group_title_in_scope(
            f.started.session.convo_id().clone(),
            "codex/price-check".into(),
            &browseros_core::BrowserProfileId::from("default".to_owned()),
            None,
            None,
        )
        .await;
    host.tab_opened(TabId(104));
    timeout(WAIT, f.peer.group_created.notified()).await?;
    assert_eq!(f.writes()[0].1["title"], "codex/price-check");
    assert_eq!(f.intervals().await?[0].claimed_at, 100);
    Ok(())
}

#[tokio::test]
async fn unknown_open_refreshes_once_then_the_census_catches_up() -> anyhow::Result<()> {
    let f = Fixture::new(TabGrouping::Automatic).await?;
    let host = f.host(None);
    let listings = || {
        f.peer
            .calls
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .filter(|(m, _)| m == "Browser.getTabs")
            .count()
    };
    // An already placed second tab lets us wait for the miss without the
    // additional group validation reads that a native create would issue.
    f.peer.tabs.lock().unwrap_or_else(|p| p.into_inner())[0]["groupId"] = json!("chosen");
    f.browser.pages.list().await?;
    let before = listings();
    host.tab_opened(TabId(104));
    host.tab_opened(TabId(101));
    timeout(WAIT, async {
        while f.activity().await.is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    assert_eq!(listings(), before + 1);
    assert_eq!(f.activity().await, [(101, 1)]);
    f.peer.clone().with_default_profile();
    finish(&host, &[101, 104]).await?;
    let claims = f.intervals().await?;
    assert_eq!(claims.len(), 2);
    assert!(claims.iter().all(|claim| claim.claimed_at == 100));
    assert_eq!(f.activity().await, [(101, 1), (104, 1)]);
    assert_eq!(f.writes().len(), 1);
    assert_eq!(f.writes()[0].1["tabIds"], json!([104]));
    Ok(())
}

#[tokio::test]
async fn replay_excludes_only_the_scratch_page_even_in_another_census() -> anyhow::Result<()> {
    let f = Fixture::new(TabGrouping::Automatic).await?;
    let host = f.host(Some(FlowRun::new(Mode::Triage, Default::default())));
    host.tab_opened(TabId(101));
    host.tab_opened(TabId(103));
    finish(&host, &[101, 103]).await?;
    finish(&f.host(None), &[101]).await?;
    assert_eq!(f.activity().await, [(103, 1)]);
    assert_eq!(f.intervals().await?.len(), 1);
    assert_eq!(f.writes().len(), 1);
    assert_eq!(f.writes()[0].1["tabIds"], json!([103]));
    Ok(())
}

#[tokio::test]
async fn explicit_mode_and_explicit_ungrouping_preserve_claims_without_group_writes()
-> anyhow::Result<()> {
    for mode in [TabGrouping::Explicit, TabGrouping::Automatic] {
        let f = Fixture::new(mode).await?;
        let host = f.host(None);
        if mode == TabGrouping::Automatic {
            f.started
                .session
                .record_explicit_placement(&[TabId(101)])
                .await;
        }
        host.tab_opened(TabId(101));
        finish(&host, &[101]).await?;
        assert_eq!(f.activity().await, [(101, 1)]);
        assert_eq!(f.intervals().await?.len(), 1);
        assert!(f.writes().is_empty());
    }
    Ok(())
}

#[tokio::test]
async fn census_places_inherited_popups_once_and_respects_native_groups() -> anyhow::Result<()> {
    for grouped in [true, false] {
        let f = Fixture::new(TabGrouping::Automatic).await?;
        finish(&f.host(None), &[101]).await?;
        let ownership = f.service.state.sessions.ownership();
        let page = f
            .browser
            .pages
            .get_info_by_tab(TabId(103))
            .await
            .ok_or_else(|| anyhow::anyhow!("missing popup"))?;
        ownership
            .claim_page_if_unowned(f.started.session.convo_id().clone(), page.page_id)
            .await;
        if grouped {
            f.peer.tabs.lock().unwrap_or_else(|p| p.into_inner())[2]["groupId"] = json!("native");
        }
        finish(&f.host(None), &[101, 103]).await?;
        let writes = f.writes();
        if grouped {
            assert_eq!(writes.len(), 1);
        } else {
            assert_eq!(writes.len(), 2);
            assert_eq!(writes[1].0, "Browser.addTabsToGroup");
            assert_eq!(writes[1].1["tabIds"], json!([103]));
        }
        // User removes both the direct claim and the popup.
        for tab in f
            .peer
            .tabs
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter_mut()
        {
            tab["groupId"] = Value::Null;
        }
        f.browser.pages.list().await?;
        finish(&f.host(None), &[101, 103]).await?;
        assert_eq!(f.writes(), writes);
        assert_eq!(
            f.intervals().await?.len(),
            1,
            "no second interval for an inherited popup"
        );
    }
    Ok(())
}

#[tokio::test]
async fn session_shutdown_discards_queued_placement() -> anyhow::Result<()> {
    let f = Fixture::new(TabGrouping::Automatic).await?;
    f.peer.pause_group_create.store(true, Ordering::SeqCst);
    let host = f.host(None);
    host.tab_opened(TabId(101));
    timeout(WAIT, f.peer.group_create_entered.notified()).await?;
    host.tab_opened(TabId(103));
    f.started.session.cancel();
    f.peer.group_create_release.notify_one();
    timeout(WAIT, host.events.drained()).await?;
    assert_eq!(f.writes().len(), 1);
    assert_eq!(f.activity().await, [(101, 1)]);
    Ok(())
}

#[tokio::test]
async fn earlier_queued_name_cannot_replace_a_later_declaration() -> anyhow::Result<()> {
    let f = Fixture::new(TabGrouping::Automatic).await?;
    f.peer.clone().with_default_profile();
    let first = f.host(None);
    f.peer.pause_group_create.store(true, Ordering::SeqCst);
    first.tab_opened(TabId(104));
    timeout(WAIT, f.peer.group_create_entered.notified()).await?;
    first.task_created_with_name(Some("Earlier"));
    timeout(WAIT, first.events.reconcile(vec![])).await?;

    let second = f.host(None);
    second.task_created_with_name(Some("Later"));
    let session = &f.started.session;
    timeout(WAIT, async {
        while session.label().await != "later"
            || f.service
                .state
                .audit_log
                .get_task_summary(session.id().as_str())
                .await?
                .and_then(|row| row.task_summary)
                .as_deref()
                != Some("later")
        {
            tokio::task::yield_now().await;
        }
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    f.peer.group_create_release.notify_one();
    finish(&second, &[]).await?;
    timeout(WAIT, first.events.drained()).await?;
    let stored = f
        .service
        .state
        .audit_log
        .get_task_summary(session.id().as_str())
        .await?
        .ok_or_else(|| anyhow::anyhow!("missing summary"))?;
    let title = f.peer.groups.lock().unwrap_or_else(|p| p.into_inner())[0]["title"].clone();
    assert_eq!(
        (session.label().await, stored.task_summary, title),
        (
            "later".to_owned(),
            Some("later".to_owned()),
            json!("codex/later")
        )
    );
    Ok(())
}

#[tokio::test]
async fn overlapping_census_respects_the_name_before_the_open() -> anyhow::Result<()> {
    let f = Fixture::new(TabGrouping::Automatic).await?;
    f.peer.clone().with_default_profile();
    f.browser.pages.list().await?;
    let opener = f.host(None);
    let other = f.host(None);
    // Hold the single database connection between the label and summary writes.
    let pause = f.service.state.audit_log.hold_writes().await?;
    opener.task_created_with_name(Some("Price Check"));
    opener.tab_opened(TabId(104));
    timeout(WAIT, async {
        while f.started.session.label().await != "price-check" {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    timeout(WAIT, other.events.reconcile(vec![(TabId(104), 300)])).await?;
    drop(pause);
    finish(&opener, &[104]).await?;
    timeout(WAIT, other.events.drained()).await?;
    let writes = f.writes();
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].1["title"], "codex/price-check");
    assert_eq!(f.activity().await, [(104, 2)]);
    Ok(())
}

#[tokio::test]
async fn session_shutdown_during_discovery_stops_add() -> anyhow::Result<()> {
    let f = Fixture::new(TabGrouping::Automatic).await?;
    finish(&f.host(None), &[101]).await?;
    let host = f.host(None);
    f.peer.pause_group_lookup.store(true, Ordering::SeqCst);
    host.tab_opened(TabId(103));
    timeout(WAIT, f.peer.group_lookup_entered.notified()).await?;
    f.started.session.cancel();
    f.peer.group_lookup_release.notify_one();
    timeout(WAIT, host.events.drained()).await?;
    assert_eq!(f.writes().len(), 1, "{:?}", f.writes());
    Ok(())
}

#[tokio::test]
async fn closed_replay_tabs_release_their_exclusions() -> anyhow::Result<()> {
    let mut f = Fixture::new(TabGrouping::Automatic).await?;
    for id in [101, 103] {
        let replay = f.host(Some(FlowRun::new(Mode::Triage, Default::default())));
        replay.tab_opened(TabId(id));
        drop(replay);
        let (_, reply) = f.request().await?;
        finish(&f.host(None), &[id]).await?;
        assert!(f.activity().await.is_empty());

        f.peer
            .tabs
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .retain(|tab| tab["tabId"] != id);
        assert!(reply.send(outcome(RunStatus::Ok, json!(true))).is_ok());
    }
    timeout(WAIT, async {
        while !f.started.session.replay_tabs().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    assert!(f.writes().is_empty());
    Ok(())
}

#[tokio::test]
async fn cancelled_confirmation_closes_only_its_created_tabs() -> anyhow::Result<()> {
    let mut f = Fixture::new(TabGrouping::Automatic).await?;
    let cancel = CancellationToken::new();
    let confirm = RunHost::new(
        f.service.page_actions(),
        &f.started,
        cancel.clone(),
        Some(FlowRun::new(Mode::Confirm, Default::default())),
        100,
    );
    confirm.tab_opened(TabId(103));
    assert_eq!(f.started.session.replay_tabs(), [103].into_iter().collect());
    cancel.cancel();
    drop(confirm);

    let (call, reply) = f.request().await?;
    let code = call
        .args
        .get("code")
        .and_then(Value::as_str)
        .unwrap_or_default();
    assert!(code.contains("p.tabId === 103"), "{code}");
    assert!(!code.contains("p.tabId === 102"), "{code}");
    assert!(reply.send(outcome(RunStatus::Ok, json!(true))).is_ok());
    timeout(WAIT, async {
        while !f.started.session.replay_tabs().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    assert!(f.writes().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_census_in_flight_at_close_cannot_adopt_the_scratch_tab() -> anyhow::Result<()> {
    let mut f = Fixture::new(TabGrouping::Automatic).await?;
    let replay = f.host(Some(FlowRun::new(Mode::Triage, Default::default())));
    replay.tab_opened(TabId(101));
    drop(replay);
    let (call, close) = f.request().await?;

    let other = f.host(None);
    let state = f.service.state.clone();
    let started = f.started.clone();
    let count = tokio::spawn(async move {
        let notes = apply(&state, &started, &[], &other.events).await;
        other.events.drained().await;
        notes
    });
    let (_, census) = f.request().await?;
    // The snapshot has already seen the tab, but the SDK reply arrives late.
    assert!(close.send(outcome(RunStatus::Ok, json!(true))).is_ok());
    tokio::task::yield_now().await;
    assert!(
        census
            .send(outcome(
                RunStatus::Ok,
                json!([{"tabId":101,"taskId":call.task}])
            ))
            .is_ok()
    );
    assert!(timeout(WAIT, count).await??.is_empty());
    assert!(f.intervals().await?.is_empty());
    assert!(f.activity().await.is_empty());
    assert!(f.writes().is_empty());
    Ok(())
}

#[tokio::test]
async fn unconfirmed_replay_close_keeps_the_exclusion() -> anyhow::Result<()> {
    let mut f = Fixture::new(TabGrouping::Automatic).await?;
    for (id, status) in [(101, RunStatus::Ok), (103, RunStatus::Error)] {
        let replay = f.host(Some(FlowRun::new(Mode::Triage, Default::default())));
        replay.tab_opened(TabId(id));
        drop(replay);
        let (_, close) = f.request().await?;
        assert!(close.send(outcome(status, json!(false))).is_ok());
    }
    finish(&f.host(None), &[101, 103]).await?;
    assert!(f.activity().await.is_empty());
    assert!(f.writes().is_empty());
    Ok(())
}

#[tokio::test]
async fn four_concurrent_sessions_claim_only_their_own_tabs_and_groups() -> anyhow::Result<()> {
    let call = tool_call_with_behavior(
        "run",
        json!({}),
        Behavior {
            tab_grouping: TabGrouping::Automatic,
            ..Behavior::default()
        },
    )
    .await?;
    let identity = call
        .identity
        .ok_or_else(|| anyhow::anyhow!("missing identity"))?;
    let mut state = call.state;
    let mut requests = state.neo.intercept_runs();
    let peer = ProfileConnection::new();
    // Four agent tabs in one window; 102 remains the user's tab in window 2.
    {
        let mut tabs = peer.tabs.lock().unwrap_or_else(|p| p.into_inner());
        tabs[2]["windowId"] = json!(1);
        let base = tabs[0].clone();
        for tab_id in [104, 105] {
            let mut tab = base.clone();
            tab["tabId"] = json!(tab_id);
            tab["targetId"] = json!(format!("T{tab_id}"));
            tab["url"] = json!(format!("https://synthetic.test/{tab_id}"));
            tab["title"] = json!(format!("Tab {tab_id}"));
            tabs.push(tab);
        }
    }
    let browser = current_session(peer.clone());
    browser.pages.list().await?;
    state.browser.set_session_for_testing(browser.clone()).await;

    let mut started = vec![StartedSession {
        session: identity.session,
        agent_label: identity.agent_label,
    }];
    let assignments = [("s1", 101), ("s2", 103), ("s3", 104), ("s4", 105)];
    for ((session_id, _), label) in assignments
        .iter()
        .zip(["alpha", "beta", "gamma", "delta"])
        .skip(1)
    {
        let session = Session::new(
            SessionId::new(*session_id),
            ClientIdentity::Ephemeral {
                slug: "codex".to_string(),
                label: "Codex".to_string(),
            },
            ConversationIdentity::new("codex", format!("agent-{label}")),
            "Codex".to_string(),
            tokio::time::Instant::now(),
        );
        state.sessions.insert_for_testing(session.clone()).await;
        started.push(StartedSession {
            session,
            agent_label: format!("Codex ({label})"),
        });
    }
    for session in &started {
        state
            .audit_log
            .record_session_start(
                session.session.id().as_str(),
                session.session.convo_id().as_str(),
                "codex",
                "Codex",
                "Codex",
                "test",
            )
            .await?;
    }
    let tabs_by_session: HashMap<String, i64> = assignments
        .iter()
        .map(|(session, tab)| ((*session).to_owned(), *tab))
        .collect();
    let convo_by_session: HashMap<String, ConvoId> = started
        .iter()
        .map(|started| {
            (
                started.session.id().as_str().to_owned(),
                started.session.convo_id().clone(),
            )
        })
        .collect();
    let service = Arc::new(ClawMcpService::new(state));

    let handles: Vec<_> = started
        .iter()
        .cloned()
        .map(|started| {
            let service = Arc::clone(&service);
            tokio::spawn(async move {
                run::call(
                    &service,
                    &started,
                    Default::default(),
                    CancellationToken::new(),
                )
                .await
            })
        })
        .collect();

    let mut initial: Vec<(String, i64, TaskKey)> = Vec::new();
    let mut open_replies = Vec::new();
    for _ in 0..4 {
        let (call, reply) = timeout(WAIT, requests.recv())
            .await?
            .ok_or_else(|| anyhow::anyhow!("missing initial SDK call"))?;
        let session = call
            .host_data
            .get("session")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow::anyhow!("missing session key: {:?}", call.host_data))?
            .to_owned();
        let tab = *tabs_by_session
            .get(&session)
            .ok_or_else(|| anyhow::anyhow!("unknown session {session}"))?;
        let task = call
            .task
            .clone()
            .ok_or_else(|| anyhow::anyhow!("missing seeded task"))?;
        call.host
            .ok_or_else(|| anyhow::anyhow!("missing host"))?
            .tab_opened(TabId(tab));
        open_replies.push(reply);
        initial.push((session, tab, task));
    }
    initial.sort_by_key(|(_, tab, _)| *tab);
    for reply in open_replies {
        assert!(reply.send(outcome(RunStatus::Ok, Value::Null)).is_ok());
    }
    let census_tabs: Vec<Value> = initial
        .iter()
        .map(|(_, tab, task)| json!({"tabId": tab, "taskId": task}))
        .collect();
    for _ in 0..4 {
        let (call, reply) = timeout(WAIT, requests.recv())
            .await?
            .ok_or_else(|| anyhow::anyhow!("missing census call"))?;
        assert!(call.host.is_none());
        assert!(
            reply
                .send(outcome(RunStatus::Ok, Value::Array(census_tabs.clone())))
                .is_ok()
        );
    }
    for handle in handles {
        let result = timeout(WAIT, handle).await??;
        assert_ne!(result.is_error, Some(true), "{result:?}");
    }

    let writes: Vec<(String, Value)> = peer
        .calls
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .iter()
        .filter(|(method, _)| {
            matches!(
                method.as_str(),
                "Browser.createTabGroup" | "Browser.addTabsToGroup"
            )
        })
        .cloned()
        .collect();
    let created: Vec<&(String, Value)> = writes
        .iter()
        .filter(|(method, _)| method == "Browser.createTabGroup")
        .collect();
    assert_eq!(created.len(), 4, "{writes:?}");
    let mut grouped: Vec<i64> = created
        .iter()
        .flat_map(|(_, params)| {
            params["tabIds"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_i64)
        })
        .collect();
    grouped.sort_unstable();
    assert_eq!(grouped, [101, 103, 104, 105], "{writes:?}");
    let titles: HashSet<String> = created
        .iter()
        .filter_map(|(_, params)| params["title"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(titles.len(), 4, "{writes:?}");

    let ownership = service.state.sessions.ownership();
    for (session, tab, _) in &initial {
        let convo = convo_by_session
            .get(session)
            .ok_or_else(|| anyhow::anyhow!("missing convo for {session}"))?;
        let pages = ownership.owned_pages(convo).await;
        assert_eq!(pages.len(), 1, "{session} owns {pages:?}");
        let page = pages
            .iter()
            .next()
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("{session} owns no page"))?;
        let info = browser
            .pages
            .get_info(page)
            .await
            .ok_or_else(|| anyhow::anyhow!("{session} page missing"))?;
        assert_eq!(info.tab_id, TabId(*tab), "{session} owns {info:?}");
    }
    Ok(())
}

mod automatic_grouping;
