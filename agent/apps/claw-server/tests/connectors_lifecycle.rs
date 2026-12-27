//! Comprehensive acceptance tests for BOSM-40 (ticket 04):
//! connect requests, clocks, place rules, real `EngineTabs` on a scripted browser,
//! post-sign-in address reads, reconnect identity confirmation, standing-access guard,
//! rename, disconnect through `removing`, stop-hook composition, `/api/v1/help/events`,
//! idle-polling provider silence, `Overview` contract fixtures, and `AppState` wiring.

#[allow(dead_code)]
#[path = "support/desktop.rs"]
mod desktop;
#[path = "support/fake_decisions.rs"]
mod fake_decisions;

use axum::{
    body::Body,
    http::{Request, StatusCode, header},
};
use browseros_cdp::{CdpError, CdpEvent, SessionId as CdpSessionId, TargetedEvents};
use browseros_core::{
    BrowserSession, BrowserSessionHooks, CdpConnection, NativeCapabilities, TabId,
};
use claw_api::models::{
    ConnectorAccess, ConnectorAccountStatus, ConnectorAddAccountPolicy,
    ConnectorEndedRequestStatus, ConnectorIdentityQuestion, ConnectorRequestPauseReason,
    ConnectorRequestStatus, ConnectorsHostedState, ConnectorsOverview, ConnectorsSetupState,
};
use claw_server::{
    AppState, build_router,
    config::Config,
    db::{
        Database,
        connectors::{AccountAccess, AccountRow, AccountRowState},
    },
    ids::SessionId,
    services::{
        billing::Billing,
        browser::{BrowserService, TabRegistry},
        connectors::{
            Access, AccountId, Call, Called, Confirm, ConnectAsk, ConnectState, ConnectorError,
            ConnectorInfo, Connectors, Deps, EngineTabs, FakePersonTabs, FakeTabOp,
            NeedsAccountReason, OverviewFreshness, PersonTabs, PlanRules, ProviderAccount,
            ProviderAccountId, ProviderAccountStatus, ProviderError, RULES, Refusal, RejectKind,
            RequestId, Tier, Waits,
            provider::synthetic::{
                DEFAULT_HOSTED_USER, DEFAULT_PROJECT, RecordedRequest, Synthetic,
                SyntheticLinkOutcome, SyntheticOutcome,
            },
        },
        help::HelpOpenParams,
        neo::NeoEngine,
    },
};
use futures_util::{StreamExt, future::BoxFuture};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tempfile::TempDir;
use tokio::sync::{Notify, broadcast, mpsc};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use url::Url;

const COCKPIT_TAB: TabId = FakePersonTabs::DEFAULT_COCKPIT_TAB;

struct Harness {
    _dir: TempDir,
    data_dir: std::path::PathBuf,
    db: Database,
    billing: Billing,
    synthetic: Synthetic,
    tabs: Arc<FakePersonTabs>,
    connectors: Connectors,
    cancel: CancellationToken,
}

impl Harness {
    async fn new() -> anyhow::Result<Self> {
        Self::with_options(RULES, fast_waits(), FakePersonTabs::new(), true).await
    }

    async fn with_options(
        rules: PlanRules,
        waits: Waits,
        tabs: FakePersonTabs,
        ultrafast: bool,
    ) -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let data_dir = dir.path().to_path_buf();
        let db = Database::open(data_dir.join("browserclaw.sqlite")).await?;
        let billing = Billing::for_test(ultrafast);
        let synthetic = Synthetic::with_default_fixture();
        let tabs = Arc::new(tabs);
        let cancel = CancellationToken::new();
        let connectors = Connectors::new(Deps {
            db: db.clone(),
            tabs: tabs.clone(),
            billing: billing.clone(),
            rules,
            waits,
            hosted_provider_factory: Some(synthetic.hosted_factory()),
            cancel: cancel.clone(),
            read_dirs: Deps::static_read_dirs(vec![data_dir.join("Downloads")]),
        });
        Ok(Self {
            _dir: dir,
            data_dir,
            db,
            billing,
            synthetic,
            tabs,
            connectors,
            cancel,
        })
    }

    async fn set_ultrafast(&self, enabled: bool) {
        self.billing.set_ultrafast_for_test(enabled).await;
        self.connectors.sync_with_plan().await;
    }

    #[allow(clippy::too_many_arguments)]
    async fn seed_account(
        &self,
        connector: &str,
        label: &str,
        address: Option<&str>,
        confirmed: bool,
        provider_status: ProviderAccountStatus,
        access: Access,
        needs_sign_in: bool,
    ) -> anyhow::Result<(AccountId, ProviderAccountId)> {
        let local_id = AccountId::generate();
        let provider_id = ProviderAccountId::generate();
        self.synthetic.add_account(
            DEFAULT_PROJECT,
            DEFAULT_HOSTED_USER,
            ProviderAccount {
                id: provider_id.clone(),
                connector: connector.to_string(),
                status: provider_status,
                disabled: false,
                display: address.map(str::to_string),
            },
            confirmed.then(|| address.map(str::to_string)).flatten(),
        );
        self.connectors
            .seed_account_for_test(AccountRow {
                id: local_id.as_str().to_string(),
                connector: connector.to_string(),
                label: label.to_string(),
                address: address.map(str::to_string),
                address_confirmed: confirmed,
                provider_account_id: provider_id.as_str().to_string(),
                access: access.into(),
                state: AccountRowState::Active,
                needs_sign_in,
                created_ms: 1_764_772_200_000, // 2025-12-03T14:30:00Z
            })
            .await?;
        Ok((local_id, provider_id))
    }

    fn identity_read_count(&self) -> usize {
        self.synthetic
            .requests()
            .iter()
            .filter(|req| {
                matches!(
                    req,
                    RecordedRequest::Run { action, .. }
                        if action == "GMAIL_GET_PROFILE"
                            || action == "GOOGLECALENDAR_GET_CURRENT_USER"
                )
            })
            .count()
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

fn fast_waits() -> Waits {
    Waits {
        authorize_poll_interval: Duration::from_millis(15),
        remove_retry_interval: Duration::from_millis(15),
        ..Waits::default()
    }
}

async fn wait_until<F, Fut>(mut predicate: F) -> anyhow::Result<()>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !predicate().await {
        anyhow::ensure!(
            std::time::Instant::now() < deadline,
            "condition did not become true within 5 s"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    Ok(())
}

// =========================================================================
// 1. Agent ask happy path, multiple waiters, wait/join/busy
// =========================================================================

#[tokio::test]
async fn agent_ask_continue_authorizing_connected_wakes_all_waiters_and_calls_finish()
-> anyhow::Result<()> {
    let h = Harness::new().await?;
    h.synthetic.push_link_outcome(SyntheticLinkOutcome::Finish {
        display: Some("work@example.test".to_string()),
        confirmed_address: Some("work@example.test".to_string()),
    });

    let mut req_events = h.connectors.subscribe_requests();
    let initial_ver = *req_events.borrow_and_update();

    // Waiter 1 opens the ask and blocks waiting.
    let c1 = h.connectors.clone();
    let waiter1 = tokio::spawn(async move {
        c1.connect(
            ConnectAsk::ByAgent {
                connector: "gmail".to_string(),
                label: "work".to_string(),
                reason: Some("Read ticket mail".to_string()),
                asked_by: Some("Claude Code".to_string()),
                session: SessionId::new("sess-1"),
            },
            Duration::from_secs(5),
        )
        .await
    });

    // Wait until the request is visible in `asked`.
    wait_until(|| async {
        h.connectors
            .overview(None)
            .await
            .ok()
            .and_then(|ov| ov.request)
            .is_some()
    })
    .await?;

    // `asked` opens nothing in the browser and ticks the request change channel.
    assert!(h.tabs.open_consent_tabs().is_empty());
    assert!(*req_events.borrow_and_update() > initial_ver);
    let ov = h.connectors.overview(None).await?;
    let req = ov
        .request
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("missing request"))?;
    assert_eq!(req.status, ConnectorRequestStatus::Asked);
    assert_eq!(req.asked_by.as_deref(), Some("Claude Code"));
    assert_eq!(req.reason.as_deref(), Some("Read ticket mail"));
    let req_id = RequestId::new(req.id.clone());

    // Waiter 2 joins the same connector+label without opening anything new.
    let c2 = h.connectors.clone();
    let waiter2 = tokio::spawn(async move {
        c2.connect(
            ConnectAsk::ByAgent {
                connector: "gmail".to_string(),
                label: "work".to_string(),
                reason: Some("Read ticket mail".to_string()),
                asked_by: Some("Claude Code".to_string()),
                session: SessionId::new("sess-1"),
            },
            Duration::from_secs(5),
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(20)).await;

    // A different target is refused as busy (`RequestOpen`).
    let busy = h
        .connectors
        .connect(
            ConnectAsk::ByAgent {
                connector: "googlecalendar".to_string(),
                label: "work".to_string(),
                reason: None,
                asked_by: Some("Claude Code".to_string()),
                session: SessionId::new("sess-2"),
            },
            Duration::ZERO,
        )
        .await;
    assert!(matches!(
        busy,
        Err(ConnectorError::Refused {
            kind: Refusal::RequestOpen,
            ..
        })
    ));

    // Person presses Continue with ReadAndChange.
    let after_confirm = h
        .connectors
        .confirm(
            &req_id,
            Confirm::Continue {
                access: Access::ReadAndChange,
                from: Some(COCKPIT_TAB),
            },
        )
        .await?;
    assert_eq!(
        after_confirm.request.as_ref().map(|r| r.status),
        Some(ConnectorRequestStatus::Authorizing)
    );

    // Both waiters wake up with Connected and the chosen access + confirmed address.
    let res1 = waiter1.await??;
    let res2 = waiter2.await??;
    for res in [&res1, &res2] {
        match res {
            ConnectState::Connected(acc) => {
                assert_eq!(acc.connector, "gmail");
                assert_eq!(acc.label, "work");
                assert_eq!(acc.address.as_deref(), Some("work@example.test"));
                assert!(acc.address_confirmed);
                assert_eq!(acc.access, Access::ReadAndChange);
            }
            other => panic!("expected Connected, got {other:?}"),
        }
    }
    assert_eq!(res1, res2);

    // `finish` was recorded once and no consent tab remains open.
    assert!(h.tabs.open_consent_tabs().is_empty());
    let finish_ops = h
        .tabs
        .ops()
        .into_iter()
        .filter(|op| matches!(op, FakeTabOp::Finish { .. }))
        .count();
    assert_eq!(finish_ops, 1);

    // Local row is persisted and shows as Connected in overview.
    let final_ov = h.connectors.overview(None).await?;
    assert!(final_ov.request.is_none());
    assert!(final_ov.ended.is_none());
    let gmail = final_ov
        .connectors
        .iter()
        .find(|c| c.id == "gmail")
        .ok_or_else(|| anyhow::anyhow!("gmail missing"))?;
    assert_eq!(gmail.accounts.len(), 1);
    assert_eq!(gmail.accounts[0].label, "work");
    assert_eq!(gmail.accounts[0].access, ConnectorAccess::ReadAndChange);
    assert_eq!(gmail.accounts[0].status, ConnectorAccountStatus::Connected);

    // Re-asking for an already connected label returns Connected immediately.
    let immediate = h
        .connectors
        .connect(
            ConnectAsk::ByAgent {
                connector: "gmail".to_string(),
                label: "work".to_string(),
                reason: None,
                asked_by: None,
                session: SessionId::new("sess-1"),
            },
            Duration::from_secs(5),
        )
        .await?;
    assert!(matches!(immediate, ConnectState::Connected(_)));
    Ok(())
}

#[tokio::test]
async fn connect_wait_returns_waiting_while_open_and_join_opens_no_second_tab() -> anyhow::Result<()>
{
    let h = Harness::new().await?;

    let first = h
        .connectors
        .connect(
            ConnectAsk::ByAgent {
                connector: "gmail".to_string(),
                label: "personal".to_string(),
                reason: Some("Check mail".to_string()),
                asked_by: Some("Claude Code".to_string()),
                session: SessionId::new("sess-1"),
            },
            Duration::from_millis(25),
        )
        .await?;
    let req_id = match first {
        ConnectState::Waiting(req) => {
            assert_eq!(req.status, ConnectorRequestStatus::Asked);
            RequestId::new(req.id)
        }
        other => panic!("expected Waiting, got {other:?}"),
    };

    // Continue -> opens exactly 1 consent tab (no scripted completion yet, stays Initiated).
    h.connectors
        .confirm(
            &req_id,
            Confirm::Continue {
                access: Access::Read,
                from: Some(COCKPIT_TAB),
            },
        )
        .await?;
    assert_eq!(h.tabs.open_consent_tabs().len(), 1);

    // Identical second ask joins the authorizing request and opens NO second tab.
    let joined = h
        .connectors
        .connect(
            ConnectAsk::ByAgent {
                connector: "gmail".to_string(),
                label: "personal".to_string(),
                reason: Some("Check mail".to_string()),
                asked_by: Some("Claude Code".to_string()),
                session: SessionId::new("sess-1"),
            },
            Duration::from_millis(25),
        )
        .await?;
    match joined {
        ConnectState::Waiting(req) => {
            assert_eq!(req.id, req_id.as_str());
            assert_eq!(req.status, ConnectorRequestStatus::Authorizing);
        }
        other => panic!("expected Waiting(Authorizing), got {other:?}"),
    }
    assert_eq!(h.tabs.open_consent_tabs().len(), 1);
    let open_calls = h
        .tabs
        .ops()
        .into_iter()
        .filter(|op| matches!(op, FakeTabOp::OpenConsent { .. }))
        .count();
    assert_eq!(open_calls, 1);

    // Different label on same connector is refused as busy.
    let busy_label = h
        .connectors
        .connect(
            ConnectAsk::ByAgent {
                connector: "gmail".to_string(),
                label: "work".to_string(),
                reason: None,
                asked_by: None,
                session: SessionId::new("sess-2"),
            },
            Duration::ZERO,
        )
        .await;
    assert!(matches!(
        busy_label,
        Err(ConnectorError::Refused {
            kind: Refusal::RequestOpen,
            ..
        })
    ));
    Ok(())
}

/// Advances Tokio's mock clock across a quiet interval (when no SQLite queries are in flight)
/// and immediately resumes wall-clock ticking so `sqlx::SqlitePool` never sees a paused clock.
async fn advance_clock(delta: Duration) {
    tokio::time::pause();
    tokio::time::advance(delta).await;
    tokio::time::resume();
}

// =========================================================================
// 2. Clocks: 20m asked, 10m authorizing (with rescue), 10m confirm_identity
// =========================================================================

#[tokio::test]
async fn clocks_continue_at_minute_19_leaves_full_10_minutes_and_each_clock_expires_properly()
-> anyhow::Result<()> {
    // Assert production default clock durations directly.
    let defaults = Waits::default();
    assert_eq!(defaults.asked_timeout, Duration::from_secs(20 * 60));
    assert_eq!(defaults.authorizing_timeout, Duration::from_secs(10 * 60));
    assert_eq!(
        defaults.confirm_identity_timeout,
        Duration::from_secs(10 * 60)
    );
    assert_eq!(defaults.ended_retention, Duration::from_secs(10 * 60));
    assert_eq!(defaults.account_list_ttl, Duration::from_secs(30));

    let waits = Waits {
        authorize_poll_interval: Duration::from_secs(30),
        ..Waits::default()
    };
    let h = Harness::with_options(RULES, waits, FakePersonTabs::new(), true).await?;

    // A) Continue at minute 19 leaves a full 10 minutes in `authorizing`.
    let res = h
        .connectors
        .connect(
            ConnectAsk::ByAgent {
                connector: "gmail".to_string(),
                label: "work".to_string(),
                reason: None,
                asked_by: Some("Claude Code".to_string()),
                session: SessionId::new("s-clock"),
            },
            Duration::ZERO,
        )
        .await?;
    let req_id = match res {
        ConnectState::Waiting(r) => RequestId::new(r.id),
        other => panic!("expected Waiting, got {other:?}"),
    };

    advance_clock(Duration::from_secs(19 * 60)).await;
    h.connectors
        .confirm(
            &req_id,
            Confirm::Continue {
                access: Access::Read,
                from: Some(COCKPIT_TAB),
            },
        )
        .await?;
    let consent_tab = h.tabs.open_consent_tabs()[0];
    let pending_id = h
        .synthetic
        .latest_linked_account_id()
        .ok_or_else(|| anyhow::anyhow!("missing pending id"))?;

    // Advance 9 minutes (total 28m, well past the original 20m asked clock): still authorizing!
    advance_clock(Duration::from_secs(9 * 60)).await;
    let ov = h.connectors.overview(None).await?;
    assert_eq!(
        ov.request.as_ref().map(|r| r.status),
        Some(ConnectorRequestStatus::Authorizing)
    );

    // Advance 2 more minutes (11m into authorizing): times out, closes consent tab, deletes pending.
    advance_clock(Duration::from_secs(2 * 60)).await;
    let ov_after = h.connectors.overview(None).await?;
    assert!(ov_after.request.is_none());
    assert_eq!(
        ov_after.ended.as_ref().map(|e| e.status),
        Some(ConnectorEndedRequestStatus::TimedOut)
    );
    assert!(!h.synthetic.has_account(&pending_id));
    assert!(h.tabs.open_consent_tabs().is_empty());
    assert!(
        h.tabs
            .ops()
            .iter()
            .any(|op| matches!(op, FakeTabOp::Close { consent } if *consent == consent_tab))
    );

    // Dismiss ended card and let the 10-minute quiet period elapse before starting a fresh ask.
    h.connectors.cancel(&req_id).await?;
    advance_clock(Duration::from_secs(10 * 60 + 1)).await;

    // B) `asked` clock running out at 20m ends `timed_out`.
    let res_b = h
        .connectors
        .connect(
            ConnectAsk::ByAgent {
                connector: "gmail".to_string(),
                label: "work".to_string(),
                reason: None,
                asked_by: Some("Claude Code".to_string()),
                session: SessionId::new("s-clock-b"),
            },
            Duration::ZERO,
        )
        .await?;
    let req_b = match res_b {
        ConnectState::Waiting(r) => RequestId::new(r.id),
        other => panic!("expected Waiting, got {other:?}"),
    };
    advance_clock(Duration::from_secs(20 * 60 + 1)).await;
    let ov_b = h.connectors.overview(None).await?;
    assert!(ov_b.request.is_none());
    assert_eq!(
        ov_b.ended.as_ref().map(|e| e.status),
        Some(ConnectorEndedRequestStatus::TimedOut)
    );
    h.connectors.cancel(&req_b).await?;

    // C) `authorizing` clock running out re-reads once and rescues an active account!
    //    Use a short authorizing timeout + slower poll interval so the poller ONLY runs its
    //    timeout-rescue final re-read (on an unpaused clock so SQLite writes never race pause).
    let rescue_waits = Waits {
        authorizing_timeout: Duration::from_millis(120),
        authorize_poll_interval: Duration::from_secs(60),
        ..Waits::default()
    };
    let h_rescue = Harness::with_options(RULES, rescue_waits, FakePersonTabs::new(), true).await?;
    let res_c = h_rescue
        .connectors
        .connect(
            ConnectAsk::ByPerson {
                connector: "gmail".to_string(),
                label: "work".to_string(),
                access: Access::ReadAndChange,
                from: Some(COCKPIT_TAB),
            },
            Duration::ZERO,
        )
        .await?;
    assert!(matches!(res_c, ConnectState::Waiting(_)));
    let pending_c = h_rescue
        .synthetic
        .latest_linked_account_id()
        .ok_or_else(|| anyhow::anyhow!("missing pending_c"))?;

    // Flip Active right before the authorizing deadline while the regular poll hasn't fired yet!
    tokio::time::sleep(Duration::from_millis(40)).await;
    h_rescue
        .synthetic
        .set_account_status(&pending_c, ProviderAccountStatus::Active);
    h_rescue.synthetic.set_account_identity(
        &pending_c,
        Some("rescued@example.test".to_string()),
        Some("rescued@example.test".to_string()),
    );
    wait_until(|| async {
        let Ok(ov) = h_rescue.connectors.overview(None).await else {
            return false;
        };
        ov.request.is_none()
            && ov
                .connectors
                .iter()
                .any(|c| c.id == "gmail" && c.accounts.len() == 1)
    })
    .await?;

    let ov_c = h_rescue.connectors.overview(None).await?;
    assert!(ov_c.request.is_none());
    assert!(ov_c.ended.is_none());
    let gmail = ov_c
        .connectors
        .iter()
        .find(|c| c.id == "gmail")
        .ok_or_else(|| anyhow::anyhow!("gmail missing"))?;
    assert_eq!(gmail.accounts.len(), 1);
    assert_eq!(
        gmail.accounts[0].address.as_deref(),
        Some("rescued@example.test")
    );
    assert_eq!(gmail.accounts[0].status, ConnectorAccountStatus::Connected);

    // D) `confirm_identity` clock running out at 10m deletes the new account and leaves old expired.
    let h_ci = Harness::with_options(RULES, fast_waits(), FakePersonTabs::new(), true).await?;
    let (old_id, _old_prov) = h_ci
        .seed_account(
            "googlecalendar",
            "work",
            Some("old@example.test"),
            true,
            ProviderAccountStatus::Expired,
            Access::ReadAndChange,
            false,
        )
        .await?;
    h_ci.synthetic
        .push_link_outcome(SyntheticLinkOutcome::DifferentAddress {
            address: "different@example.test".to_string(),
            display: Some("different@example.test".to_string()),
        });
    h_ci.connectors
        .connect(
            ConnectAsk::Reconnect {
                account: old_id.clone(),
                access: Access::ReadAndChange,
                from: Some(COCKPIT_TAB),
            },
            Duration::ZERO,
        )
        .await?;
    let new_prov_d = h_ci
        .synthetic
        .latest_linked_account_id()
        .ok_or_else(|| anyhow::anyhow!("missing new_prov_d"))?;
    wait_until(|| async {
        h_ci.connectors
            .overview(None)
            .await
            .ok()
            .and_then(|ov| ov.request)
            .is_some_and(|r| r.status == ConnectorRequestStatus::ConfirmIdentity)
    })
    .await?;

    advance_clock(Duration::from_secs(10 * 60 + 1)).await;
    let ov_ci_expired = h_ci.connectors.overview(None).await?;
    assert!(ov_ci_expired.request.is_none());
    assert_eq!(
        ov_ci_expired.ended.as_ref().map(|e| e.status),
        Some(ConnectorEndedRequestStatus::TimedOut)
    );
    assert!(
        !h_ci.synthetic.has_account(&new_prov_d),
        "timed-out confirm_identity must delete the newly signed-in provider account"
    );
    let gcal = ov_ci_expired
        .connectors
        .iter()
        .find(|c| c.id == "googlecalendar")
        .ok_or_else(|| anyhow::anyhow!("gcal missing"))?;
    assert_eq!(gcal.accounts.len(), 1);
    assert_eq!(gcal.accounts[0].id, old_id.as_str());
    assert_eq!(gcal.accounts[0].status, ConnectorAccountStatus::Expired);
    Ok(())
}

// =========================================================================
// 3. Rescued reconnect (after clock or closed tab) still goes through 7.5
// =========================================================================

#[tokio::test]
async fn rescued_reconnect_after_clock_or_closed_tab_waits_in_confirm_identity()
-> anyhow::Result<()> {
    // Case 1: Rescued when `authorizing` clock runs out, with unconfirmed address -> confirm_identity.
    let clock_waits = Waits {
        authorizing_timeout: Duration::from_millis(120),
        authorize_poll_interval: Duration::from_secs(60),
        ..Waits::default()
    };
    let h1 = Harness::with_options(RULES, clock_waits, FakePersonTabs::new(), true).await?;

    let (old_id, _old_prov) = h1
        .seed_account(
            "gmail",
            "work",
            Some("work@example.test"),
            true,
            ProviderAccountStatus::Expired,
            Access::ReadAndChange,
            false,
        )
        .await?;

    h1.connectors
        .connect(
            ConnectAsk::Reconnect {
                account: old_id.clone(),
                access: Access::ReadAndChange,
                from: Some(COCKPIT_TAB),
            },
            Duration::ZERO,
        )
        .await?;
    let p1 = h1
        .synthetic
        .latest_linked_account_id()
        .ok_or_else(|| anyhow::anyhow!("missing p1"))?;

    tokio::time::sleep(Duration::from_millis(40)).await;
    // Becomes Active right before timeout with NO confirmed address!
    h1.synthetic
        .set_account_status(&p1, ProviderAccountStatus::Active);
    h1.synthetic.set_account_identity(&p1, None, None);

    wait_until(|| async {
        h1.connectors
            .overview(None)
            .await
            .ok()
            .and_then(|ov| ov.request)
            .is_some_and(|r| r.status == ConnectorRequestStatus::ConfirmIdentity)
    })
    .await?;

    let ov1 = h1.connectors.overview(None).await?;
    let req1 = ov1
        .request
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("expected confirm_identity after clock rescue"))?;
    assert_eq!(req1.status, ConnectorRequestStatus::ConfirmIdentity);
    assert_eq!(req1.question, Some(ConnectorIdentityQuestion::SameAccount));
    h1.connectors
        .cancel(&RequestId::new(req1.id.clone()))
        .await?;
    assert!(!h1.synthetic.has_account(&p1));

    // Case 2: Rescued when sign-in tab closes just after turning active, unconfirmed -> confirm_identity.
    let h2 = Harness::with_options(RULES, fast_waits(), FakePersonTabs::new(), true).await?;
    let (old_id2, _) = h2
        .seed_account(
            "gmail",
            "work",
            Some("work@example.test"),
            true,
            ProviderAccountStatus::Expired,
            Access::ReadAndChange,
            false,
        )
        .await?;
    h2.connectors
        .connect(
            ConnectAsk::Reconnect {
                account: old_id2.clone(),
                access: Access::ReadAndChange,
                from: Some(COCKPIT_TAB),
            },
            Duration::ZERO,
        )
        .await?;
    let p2 = h2
        .synthetic
        .latest_linked_account_id()
        .ok_or_else(|| anyhow::anyhow!("missing p2"))?;
    let consent_tab = h2.tabs.open_consent_tabs()[0];
    // Close tab AND turn active with no confirmed address before next poll.
    h2.tabs.close_tab(consent_tab);
    h2.synthetic
        .set_account_status(&p2, ProviderAccountStatus::Active);
    h2.synthetic.set_account_identity(&p2, None, None);

    wait_until(|| async {
        h2.connectors
            .overview(None)
            .await
            .ok()
            .and_then(|ov| ov.request)
            .is_some_and(|r| r.status == ConnectorRequestStatus::ConfirmIdentity)
    })
    .await?;
    let ov2 = h2.connectors.overview(None).await?;
    let req2 = ov2
        .request
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("expected confirm_identity after closed-tab rescue"))?;
    assert_eq!(req2.status, ConnectorRequestStatus::ConfirmIdentity);
    assert_eq!(req2.question, Some(ConnectorIdentityQuestion::SameAccount));
    Ok(())
}

// =========================================================================
// 4. Continue again (from authorizing and from confirm_identity)
// =========================================================================

#[tokio::test]
async fn continue_again_from_authorizing_and_confirm_identity_replaces_account_and_tab()
-> anyhow::Result<()> {
    let waits = Waits {
        authorize_poll_interval: Duration::from_secs(30),
        ..Waits::default()
    };
    let h = Harness::with_options(RULES, waits, FakePersonTabs::new(), true).await?;

    let (old_id, _old_prov) = h
        .seed_account(
            "gmail",
            "work",
            Some("work@example.test"),
            true,
            ProviderAccountStatus::Expired,
            Access::ReadAndChange,
            false,
        )
        .await?;

    // Start reconnect -> `authorizing` (link 1, tab 1).
    let started = h
        .connectors
        .connect(
            ConnectAsk::Reconnect {
                account: old_id.clone(),
                access: Access::ReadAndChange,
                from: Some(COCKPIT_TAB),
            },
            Duration::ZERO,
        )
        .await?;
    let req_id = match started {
        ConnectState::Waiting(r) => RequestId::new(r.id),
        other => panic!("expected Waiting, got {other:?}"),
    };
    let link1 = h
        .synthetic
        .latest_linked_account_id()
        .ok_or_else(|| anyhow::anyhow!("missing link1"))?;
    let tab1 = h.tabs.open_consent_tabs()[0];

    // Advance 8 minutes into authorizing, then press Continue again while tab 1 is STILL OPEN!
    advance_clock(Duration::from_secs(8 * 60)).await;
    let ov_again1 = h
        .connectors
        .confirm(
            &req_id,
            Confirm::Continue {
                access: Access::Read, // original ReadAndChange must be kept!
                from: Some(COCKPIT_TAB),
            },
        )
        .await?;
    assert_eq!(
        ov_again1.request.as_ref().map(|r| r.status),
        Some(ConnectorRequestStatus::Authorizing)
    );
    assert_eq!(
        ov_again1.request.as_ref().and_then(|r| r.access),
        Some(ConnectorAccess::ReadAndChange)
    );
    assert!(!h.synthetic.has_account(&link1), "link1 must be deleted");
    assert!(
        h.tabs
            .ops()
            .iter()
            .any(|op| matches!(op, FakeTabOp::Close { consent } if *consent == tab1)),
        "tab1 must be closed"
    );
    let open_after_1 = h.tabs.open_consent_tabs();
    assert_eq!(open_after_1.len(), 1, "exactly one consent tab open");
    assert_ne!(open_after_1[0], tab1);
    let link2 = h
        .synthetic
        .latest_linked_account_id()
        .ok_or_else(|| anyhow::anyhow!("missing link2"))?;
    assert_ne!(link2, link1);

    // Verify authorizing clock restarted: 8 minutes later (16m after original start), still authorizing!
    advance_clock(Duration::from_secs(8 * 60)).await;
    assert_eq!(
        h.connectors
            .overview(None)
            .await?
            .request
            .as_ref()
            .map(|r| r.status),
        Some(ConnectorRequestStatus::Authorizing)
    );
    h.connectors.cancel(&req_id).await?;

    // Now test "Sign in again" (`Continue`) from `confirm_identity` on a fast-polling harness!
    let h_ci = Harness::with_options(RULES, fast_waits(), FakePersonTabs::new(), true).await?;
    let (old_id_ci, _) = h_ci
        .seed_account(
            "gmail",
            "work",
            Some("work@example.test"),
            true,
            ProviderAccountStatus::Expired,
            Access::ReadAndChange,
            false,
        )
        .await?;
    h_ci.synthetic
        .push_link_outcome(SyntheticLinkOutcome::DifferentAddress {
            address: "wrong@example.test".to_string(),
            display: Some("wrong@example.test".to_string()),
        });
    let started_ci = h_ci
        .connectors
        .connect(
            ConnectAsk::Reconnect {
                account: old_id_ci,
                access: Access::ReadAndChange,
                from: Some(COCKPIT_TAB),
            },
            Duration::ZERO,
        )
        .await?;
    let req_ci = match started_ci {
        ConnectState::Waiting(r) => RequestId::new(r.id),
        other => panic!("expected Waiting, got {other:?}"),
    };
    let link_ci1 = h_ci
        .synthetic
        .latest_linked_account_id()
        .ok_or_else(|| anyhow::anyhow!("missing link_ci1"))?;
    wait_until(|| async {
        h_ci.connectors
            .overview(None)
            .await
            .ok()
            .and_then(|ov| ov.request)
            .is_some_and(|r| r.status == ConnectorRequestStatus::ConfirmIdentity)
    })
    .await?;
    assert!(h_ci.tabs.open_consent_tabs().is_empty());

    // Press "Sign in again" (`Continue`) from `confirm_identity` -> deletes link_ci1, opens link_ci2 + 1 tab.
    let ov_again2 = h_ci
        .connectors
        .confirm(
            &req_ci,
            Confirm::Continue {
                access: Access::Read, // original ReadAndChange must be kept!
                from: Some(COCKPIT_TAB),
            },
        )
        .await?;
    assert_eq!(
        ov_again2.request.as_ref().map(|r| r.status),
        Some(ConnectorRequestStatus::Authorizing)
    );
    assert_eq!(
        ov_again2.request.as_ref().and_then(|r| r.access),
        Some(ConnectorAccess::ReadAndChange)
    );
    assert!(
        !h_ci.synthetic.has_account(&link_ci1),
        "link_ci1 must be deleted"
    );
    assert_eq!(h_ci.tabs.open_consent_tabs().len(), 1);
    let link_ci2 = h_ci
        .synthetic
        .latest_linked_account_id()
        .ok_or_else(|| anyhow::anyhow!("missing link_ci2"))?;
    assert_ne!(link_ci2, link_ci1);
    Ok(())
}

// =========================================================================
// 5. Every ending closes the consent tab; Cancel wins even if just active;
//    Provider Failed / Expired; Tab closed before vs after active
// =========================================================================

#[tokio::test]
async fn every_non_success_ending_closes_consent_tab_and_provider_failures_end_at_once()
-> anyhow::Result<()> {
    let h = Harness::new().await?;

    // 1. Cancel while pending account just turned Active -> active provider account is deleted, tab closed!
    let res1 = h
        .connectors
        .connect(
            ConnectAsk::ByPerson {
                connector: "gmail".to_string(),
                label: "work".to_string(),
                access: Access::ReadAndChange,
                from: Some(COCKPIT_TAB),
            },
            Duration::ZERO,
        )
        .await?;
    let req1 = match res1 {
        ConnectState::Waiting(r) => RequestId::new(r.id),
        other => panic!("expected Waiting, got {other:?}"),
    };
    let tab1 = h.tabs.open_consent_tabs()[0];
    let prov1 = h
        .synthetic
        .latest_linked_account_id()
        .ok_or_else(|| anyhow::anyhow!("missing prov1"))?;
    // Flip active right before Cancel!
    h.synthetic
        .set_account_status(&prov1, ProviderAccountStatus::Active);
    let ov_cancel = h.connectors.cancel(&req1).await?;
    assert!(ov_cancel.request.is_none());
    assert_eq!(
        ov_cancel.ended.as_ref().map(|e| e.status),
        Some(ConnectorEndedRequestStatus::Cancelled)
    );
    assert!(
        !h.synthetic.has_account(&prov1),
        "Cancel must delete pending account even if it just turned active"
    );
    assert!(
        h.tabs
            .ops()
            .iter()
            .any(|op| matches!(op, FakeTabOp::Close { consent } if *consent == tab1))
    );
    assert!(h.connectors.db_for_test().list_accounts().await?.is_empty());

    // 2. Provider reports Failed -> ends at once as `failed` (never `cancelled`, no cause), tab closed.
    h.synthetic.push_link_outcome(SyntheticLinkOutcome::Fail);
    let c_fail = h.connectors.clone();
    let failed_wait = tokio::spawn(async move {
        c_fail
            .connect(
                ConnectAsk::ByPerson {
                    connector: "gmail".to_string(),
                    label: "work".to_string(),
                    access: Access::Read,
                    from: Some(COCKPIT_TAB),
                },
                Duration::from_secs(5),
            )
            .await
    });
    let outcome_fail = failed_wait.await??;
    assert_eq!(outcome_fail, ConnectState::Failed);
    let ov_fail = h.connectors.overview(None).await?;
    assert_eq!(
        ov_fail.ended.as_ref().map(|e| e.status),
        Some(ConnectorEndedRequestStatus::Failed)
    );
    let fail_json = serde_json::to_value(&ov_fail)?;
    assert!(fail_json["ended"].get("cause").is_none());
    assert!(h.tabs.open_consent_tabs().is_empty());
    assert!(
        h.tabs
            .ops()
            .iter()
            .filter(|op| matches!(op, FakeTabOp::Close { .. }))
            .count()
            >= 2
    );

    // 3. Provider reports Expired -> ends at once as `timed_out` (never `cancelled`, no cause), tab closed.
    h.synthetic.push_link_outcome(SyntheticLinkOutcome::Expire);
    let outcome_exp = h
        .connectors
        .connect(
            ConnectAsk::ByPerson {
                connector: "gmail".to_string(),
                label: "work".to_string(),
                access: Access::Read,
                from: Some(COCKPIT_TAB),
            },
            Duration::from_secs(5),
        )
        .await?;
    assert_eq!(outcome_exp, ConnectState::TimedOut);
    let ov_exp = h.connectors.overview(None).await?;
    assert_eq!(
        ov_exp.ended.as_ref().map(|e| e.status),
        Some(ConnectorEndedRequestStatus::TimedOut)
    );
    let exp_json = serde_json::to_value(&ov_exp)?;
    assert!(exp_json["ended"].get("cause").is_none());
    assert!(h.tabs.open_consent_tabs().is_empty());

    // 4. Sign-in tab closed BEFORE active -> back to `asked` with `pausedBy: sign_in_closed`,
    //    `close` recorded, pending account deleted, second Continue opens new link and succeeds.
    let res4 = h
        .connectors
        .connect(
            ConnectAsk::ByPerson {
                connector: "gmail".to_string(),
                label: "work".to_string(),
                access: Access::Read,
                from: Some(COCKPIT_TAB),
            },
            Duration::ZERO,
        )
        .await?;
    let req4 = match res4 {
        ConnectState::Waiting(r) => RequestId::new(r.id),
        other => panic!("expected Waiting, got {other:?}"),
    };
    let tab4 = h.tabs.open_consent_tabs()[0];
    let prov4 = h
        .synthetic
        .latest_linked_account_id()
        .ok_or_else(|| anyhow::anyhow!("missing prov4"))?;
    h.tabs.close_tab(tab4);

    wait_until(|| async {
        h.connectors
            .overview(None)
            .await
            .ok()
            .and_then(|ov| ov.request)
            .is_some_and(|r| {
                r.status == ConnectorRequestStatus::Asked
                    && r.paused_by == Some(ConnectorRequestPauseReason::SignInClosed)
            })
    })
    .await?;
    assert!(!h.synthetic.has_account(&prov4));
    assert!(
        h.tabs
            .ops()
            .iter()
            .any(|op| matches!(op, FakeTabOp::Close { consent } if *consent == tab4))
    );

    // Second Continue opens a new link and completes!
    h.synthetic.push_link_outcome(SyntheticLinkOutcome::Finish {
        display: Some("work@example.test".to_string()),
        confirmed_address: Some("work@example.test".to_string()),
    });
    h.connectors
        .confirm(
            &req4,
            Confirm::Continue {
                access: Access::Read,
                from: Some(COCKPIT_TAB),
            },
        )
        .await?;
    wait_until(|| async {
        h.connectors
            .overview(None)
            .await
            .ok()
            .is_some_and(|ov| ov.request.is_none())
    })
    .await?;
    assert_eq!(
        h.connectors
            .db_for_test()
            .list_active_accounts()
            .await?
            .len(),
        1
    );

    // 5. Sign-in tab closed JUST AFTER turning active -> account kept, ends `connected`.
    let res5 = h
        .connectors
        .connect(
            ConnectAsk::ByPerson {
                connector: "gmail".to_string(),
                label: "personal".to_string(),
                access: Access::Read,
                from: Some(COCKPIT_TAB),
            },
            Duration::ZERO,
        )
        .await?;
    assert!(matches!(res5, ConnectState::Waiting(_)));
    let tab5 = h.tabs.open_consent_tabs()[0];
    let prov5 = h
        .synthetic
        .latest_linked_account_id()
        .ok_or_else(|| anyhow::anyhow!("missing prov5"))?;
    h.synthetic
        .set_account_status(&prov5, ProviderAccountStatus::Active);
    h.synthetic.set_account_identity(
        &prov5,
        Some("personal@example.test".to_string()),
        Some("personal@example.test".to_string()),
    );
    h.tabs.close_tab(tab5);

    wait_until(|| async {
        h.connectors
            .overview(None)
            .await
            .ok()
            .is_some_and(|ov| ov.request.is_none())
    })
    .await?;
    assert_eq!(
        h.connectors
            .db_for_test()
            .list_active_accounts()
            .await?
            .len(),
        2
    );
    assert!(
        h.tabs
            .ops()
            .iter()
            .any(|op| matches!(op, FakeTabOp::Finish { consent, .. } if *consent == tab5))
    );
    Ok(())
}

// =========================================================================
// 6. Nothing shifts under an open request: rename refused; plan loss clears it
// =========================================================================

#[tokio::test]
async fn under_open_request_rename_to_label_is_refused_until_ended_and_plan_loss_clears_request()
-> anyhow::Result<()> {
    let h = Harness::new().await?;
    let (personal_id, _) = h
        .seed_account(
            "gmail",
            "personal",
            Some("personal@example.test"),
            true,
            ProviderAccountStatus::Active,
            Access::Read,
            false,
        )
        .await?;

    let res = h
        .connectors
        .connect(
            ConnectAsk::ByAgent {
                connector: "gmail".to_string(),
                label: "work".to_string(),
                reason: None,
                asked_by: None,
                session: SessionId::new("sess-lock"),
            },
            Duration::ZERO,
        )
        .await?;
    let req_id = match res {
        ConnectState::Waiting(r) => RequestId::new(r.id),
        other => panic!("expected Waiting, got {other:?}"),
    };

    // Renaming another account to the open request's label is refused as LabelTaken.
    assert!(matches!(
        h.connectors.rename(&personal_id, "work").await,
        Err(ConnectorError::Refused {
            kind: Refusal::LabelTaken,
            ..
        })
    ));

    // Once the request ends, rename succeeds.
    h.connectors.cancel(&req_id).await?;
    let ov_renamed = h.connectors.rename(&personal_id, "work").await?;
    let gmail = ov_renamed
        .connectors
        .iter()
        .find(|c| c.id == "gmail")
        .ok_or_else(|| anyhow::anyhow!("gmail missing"))?;
    assert_eq!(gmail.accounts[0].label, "work");

    // Losing Ultrafast while a connect request is open clears the request cleanly.
    let res2 = h
        .connectors
        .connect(
            ConnectAsk::ByAgent {
                connector: "googlecalendar".to_string(),
                label: "work".to_string(),
                reason: None,
                asked_by: None,
                session: SessionId::new("sess-plan-drop"),
            },
            Duration::ZERO,
        )
        .await?;
    assert!(matches!(res2, ConnectState::Waiting(_)));
    h.set_ultrafast(false).await;
    let ov_off = h.connectors.overview(None).await?;
    assert_eq!(ov_off.setup, ConnectorsSetupState::NotSetUp);
    assert_eq!(ov_off.hosted, ConnectorsHostedState::NeedsPlan);
    assert!(ov_off.request.is_none());
    Ok(())
}

// =========================================================================
// 7. Ended request memory (10m), dismiss, and joining a person's request
// =========================================================================

#[tokio::test]
async fn ended_request_remembered_ten_minutes_joined_on_person_start_and_cleared_by_cancel()
-> anyhow::Result<()> {
    let h = Harness::with_options(RULES, Waits::default(), FakePersonTabs::new(), true).await?;

    let first = h
        .connectors
        .connect(
            ConnectAsk::ByAgent {
                connector: "googlecalendar".to_string(),
                label: "work".to_string(),
                reason: Some("Block showtime".to_string()),
                asked_by: Some("Claude Code".to_string()),
                session: SessionId::new("s-end"),
            },
            Duration::ZERO,
        )
        .await?;
    let req_id = match first {
        ConnectState::Waiting(r) => RequestId::new(r.id),
        other => panic!("expected Waiting, got {other:?}"),
    };
    h.connectors.cancel(&req_id).await?;

    let mut events = h.connectors.subscribe_requests();
    let ver_before = *events.borrow_and_update();

    // Repeated agent ask within 10 minutes returns Cancelled and raises NOTHING.
    let repeated = h
        .connectors
        .connect(
            ConnectAsk::ByAgent {
                connector: "googlecalendar".to_string(),
                label: "work".to_string(),
                reason: Some("Block showtime".to_string()),
                asked_by: Some("Claude Code".to_string()),
                session: SessionId::new("s-end"),
            },
            Duration::from_secs(30),
        )
        .await?;
    assert_eq!(repeated, ConnectState::Cancelled);
    assert_eq!(*events.borrow_and_update(), ver_before);
    assert!(h.connectors.overview(None).await?.request.is_none());

    // Person starts a request for the same connector and label -> agent's next ask joins it!
    let person_req = h
        .connectors
        .connect(
            ConnectAsk::ByPerson {
                connector: "googlecalendar".to_string(),
                label: "work".to_string(),
                access: Access::ReadAndChange,
                from: Some(COCKPIT_TAB),
            },
            Duration::ZERO,
        )
        .await?;
    let person_req_id = match person_req {
        ConnectState::Waiting(r) => RequestId::new(r.id),
        other => panic!("expected Waiting, got {other:?}"),
    };
    let joined = h
        .connectors
        .connect(
            ConnectAsk::ByAgent {
                connector: "googlecalendar".to_string(),
                label: "work".to_string(),
                reason: None,
                asked_by: Some("Claude Code".to_string()),
                session: SessionId::new("s-end"),
            },
            Duration::ZERO,
        )
        .await?;
    match joined {
        ConnectState::Waiting(r) => assert_eq!(r.id, person_req_id.as_str()),
        other => panic!("expected Waiting joining person's request, got {other:?}"),
    }

    // Cancel opens `ended`; `cancel` on the ended id dismisses the visible card only.
    // The 10-minute agent quiet period for `(googlecalendar, work)` stays active across dismissal!
    let ov_ended = h.connectors.cancel(&person_req_id).await?;
    assert!(ov_ended.ended.is_some());
    let ov_dismissed = h.connectors.cancel(&person_req_id).await?;
    assert!(ov_dismissed.ended.is_none());

    let repeat_after_dismiss = h
        .connectors
        .connect(
            ConnectAsk::ByAgent {
                connector: "googlecalendar".to_string(),
                label: "work".to_string(),
                reason: None,
                asked_by: None,
                session: SessionId::new("s-end-dismissed"),
            },
            Duration::ZERO,
        )
        .await?;
    assert_eq!(
        repeat_after_dismiss,
        ConnectState::Cancelled,
        "dismissing the quiet card must keep the 10-minute agent answer for (googlecalendar, work)"
    );
    assert!(
        h.connectors.overview(None).await?.request.is_none(),
        "dismissed ask must not reopen a new request inside 10 minutes"
    );

    // Declining an unrelated connector (`gmail`) must NOT erase the 10-minute quiet period
    // for `(googlecalendar, work)` — nor vice versa.
    let gmail_ask = h
        .connectors
        .connect(
            ConnectAsk::ByAgent {
                connector: "gmail".to_string(),
                label: "work".to_string(),
                reason: None,
                asked_by: Some("Claude Code".to_string()),
                session: SessionId::new("s-end-gmail"),
            },
            Duration::ZERO,
        )
        .await?;
    let gmail_id = match gmail_ask {
        ConnectState::Waiting(r) => RequestId::new(r.id),
        other => panic!("expected Waiting for unrelated gmail, got {other:?}"),
    };
    h.connectors.cancel(&gmail_id).await?;

    let repeat_cal_after_gmail = h
        .connectors
        .connect(
            ConnectAsk::ByAgent {
                connector: "googlecalendar".to_string(),
                label: "work".to_string(),
                reason: None,
                asked_by: None,
                session: SessionId::new("s-end-cal-again"),
            },
            Duration::ZERO,
        )
        .await?;
    assert_eq!(
        repeat_cal_after_gmail,
        ConnectState::Cancelled,
        "declining an unrelated connector must not clear googlecalendar's 10-minute quiet period"
    );
    assert!(h.connectors.overview(None).await?.request.is_none());

    // A person can still resume `(googlecalendar, work)` explicitly during the quiet period.
    h.synthetic.push_link_outcome(SyntheticLinkOutcome::Abandon);
    let person_resume = h
        .connectors
        .connect(
            ConnectAsk::ByPerson {
                connector: "googlecalendar".to_string(),
                label: "work".to_string(),
                access: Access::ReadAndChange,
                from: Some(COCKPIT_TAB),
            },
            Duration::ZERO,
        )
        .await?;
    let resume_id = match person_resume {
        ConnectState::Waiting(r) => RequestId::new(r.id),
        other => panic!("expected Waiting when person resumes explicitly, got {other:?}"),
    };
    h.connectors.cancel(&resume_id).await?;

    // Wait out the full 10-minute retention; afterward the agent's ask starts a fresh request!
    advance_clock(Duration::from_secs(10 * 60 + 1)).await;
    let fresh2 = h
        .connectors
        .connect(
            ConnectAsk::ByAgent {
                connector: "googlecalendar".to_string(),
                label: "work".to_string(),
                reason: None,
                asked_by: None,
                session: SessionId::new("s-end3"),
            },
            Duration::ZERO,
        )
        .await?;
    assert!(matches!(fresh2, ConnectState::Waiting(_)));
    let fresh_gmail = {
        if let ConnectState::Waiting(r) = fresh2 {
            h.connectors.cancel(&RequestId::new(r.id)).await?;
        }
        h.connectors
            .connect(
                ConnectAsk::ByAgent {
                    connector: "gmail".to_string(),
                    label: "work".to_string(),
                    reason: None,
                    asked_by: None,
                    session: SessionId::new("s-end4"),
                },
                Duration::ZERO,
            )
            .await?
    };
    assert!(matches!(fresh_gmail, ConnectState::Waiting(_)));
    Ok(())
}

// =========================================================================
// 8. Place rules & Consent URL validation
// =========================================================================

#[tokio::test]
async fn place_rules_and_consent_url_validation() -> anyhow::Result<()> {
    let fake = FakePersonTabs::empty();
    // Two profiles: work (window 20) and personal (window 30, active last!).
    fake.add_window(20, "live-ctx-work", false);
    fake.add_window(30, "live-ctx-personal", true);
    fake.add_cockpit_tab(TabId(201), 20, Some("live-ctx-work".to_string()));
    fake.add_web_tab(TabId(202), 20, Some("live-ctx-work".to_string()));

    let h = Harness::with_options(RULES, fast_waits(), fake, true).await?;

    let asked = h
        .connectors
        .connect(
            ConnectAsk::ByAgent {
                connector: "gmail".to_string(),
                label: "work".to_string(),
                reason: None,
                asked_by: None,
                session: SessionId::new("s-place"),
            },
            Duration::ZERO,
        )
        .await?;
    let req_id = match asked {
        ConnectState::Waiting(r) => RequestId::new(r.id),
        other => panic!("expected Waiting, got {other:?}"),
    };

    // Continue from a non-cockpit web tab opens nothing and leaves `asked`.
    let ov_web = h
        .connectors
        .confirm(
            &req_id,
            Confirm::Continue {
                access: Access::Read,
                from: Some(TabId(202)),
            },
        )
        .await?;
    assert_eq!(
        ov_web.request.as_ref().map(|r| r.status),
        Some(ConnectorRequestStatus::Asked)
    );
    assert!(h.tabs.open_consent_tabs().is_empty());

    // Continue with no tab opens nothing and leaves `asked`.
    let ov_none = h
        .connectors
        .confirm(
            &req_id,
            Confirm::Continue {
                access: Access::Read,
                from: None,
            },
        )
        .await?;
    assert_eq!(
        ov_none.request.as_ref().map(|r| r.status),
        Some(ConnectorRequestStatus::Asked)
    );
    assert!(h.tabs.open_consent_tabs().is_empty());

    // Continue from work profile's cockpit tab opens in work profile (window 20), NOT personal (30)!
    let ov_ok = h
        .connectors
        .confirm(
            &req_id,
            Confirm::Continue {
                access: Access::Read,
                from: Some(TabId(201)),
            },
        )
        .await?;
    assert_eq!(
        ov_ok.request.as_ref().map(|r| r.status),
        Some(ConnectorRequestStatus::Authorizing)
    );
    let open_op = h
        .tabs
        .ops()
        .into_iter()
        .find_map(|op| match op {
            FakeTabOp::OpenConsent {
                target_window,
                live_profile_id,
                ..
            } => Some((target_window, live_profile_id)),
            _ => None,
        })
        .ok_or_else(|| anyhow::anyhow!("missing OpenConsent op"))?;
    assert_eq!(open_op.0, Some(20));
    assert_eq!(open_op.1.as_deref(), Some("live-ctx-work"));

    // Now remove window 20 (leaving ONLY personal's window 30) while keeping tab 201 for place():
    // Continue again -> `no_window`! Must NOT open in personal profile's window 30!
    h.tabs.remove_window_only(20);
    let ov_no_win = h
        .connectors
        .confirm(
            &req_id,
            Confirm::Continue {
                access: Access::Read,
                from: Some(TabId(201)),
            },
        )
        .await?;
    let paused = ov_no_win
        .request
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("expected paused request"))?;
    assert_eq!(paused.status, ConnectorRequestStatus::Asked);
    assert_eq!(
        paused.paused_by,
        Some(ConnectorRequestPauseReason::NoWindow)
    );
    assert!(h.tabs.open_consent_tabs().is_empty());

    // Verify fake was NEVER asked to open with neither window nor profile.
    for op in h.tabs.ops() {
        if let FakeTabOp::OpenConsent { place, .. } = op {
            assert!(place.window_id > 0);
            assert!(place.live_profile_id.is_some());
        }
    }
    h.connectors.cancel(&req_id).await?;

    // Restore work window and test invalid consent URLs (http and foreign host).
    h.tabs.add_window(20, "live-ctx-work", false);
    for bad_url in [
        "http://connect.composio.dev/link/insecure",
        "https://evil.example.test/phish",
    ] {
        h.tabs.clear_ops();
        h.synthetic.push_link_url(Url::parse(bad_url)?);
        let outcome = h
            .connectors
            .connect(
                ConnectAsk::ByPerson {
                    connector: "gmail".to_string(),
                    label: "work".to_string(),
                    access: Access::Read,
                    from: Some(TabId(201)),
                },
                Duration::ZERO,
            )
            .await?;
        assert_eq!(outcome, ConnectState::Failed, "bad_url={bad_url}");
        assert!(
            !h.tabs
                .ops()
                .iter()
                .any(|op| matches!(op, FakeTabOp::OpenConsent { .. })),
            "bad_url={bad_url} must never open a tab"
        );
        let pending = h
            .synthetic
            .latest_linked_account_id()
            .ok_or_else(|| anyhow::anyhow!("missing pending"))?;
        assert!(!h.synthetic.has_account(&pending));
    }
    Ok(())
}

// =========================================================================
// 9. Address reads: count, pins, concurrency lock, fallbacks, check_address,
//    constant-off switch
// =========================================================================

#[tokio::test]
async fn address_reads_hold_prepare_lock_respect_fallbacks_check_address_and_constant_off()
-> anyhow::Result<()> {
    let h = Harness::new().await?;

    // Seed one existing connected account so we can test concurrent `call` waiting on `prepare_lock`.
    let (_existing_id, existing_prov) = h
        .seed_account(
            "googlecalendar",
            "work",
            Some("cal@example.test"),
            true,
            ProviderAccountStatus::Active,
            Access::Read,
            false,
        )
        .await?;

    // Listing makes ZERO identity reads.
    let _ = h.connectors.overview(None).await?;
    assert_eq!(h.identity_read_count(), 0);

    // Gate `GMAIL_GET_PROFILE` so a concurrent `call`'s `prepare` arrives right between the
    // address read's `prepare` and `run`!
    let read_started = Arc::new(Notify::new());
    let read_release = Arc::new(Notify::new());
    h.synthetic.push_action_outcome(
        "GMAIL_GET_PROFILE",
        SyntheticOutcome::Gated {
            started: read_started.clone(),
            release: read_release.clone(),
            then: Box::new(SyntheticOutcome::Succeed(
                json!({ "emailAddress": "inbox@example.test" }),
            )),
        },
    );
    h.synthetic.push_link_outcome(SyntheticLinkOutcome::Finish {
        display: Some("Inbox Display Name".to_string()),
        confirmed_address: Some("inbox@example.test".to_string()),
    });

    let c_connect = h.connectors.clone();
    let connect_task = tokio::spawn(async move {
        c_connect
            .connect(
                ConnectAsk::ByPerson {
                    connector: "gmail".to_string(),
                    label: "inbox".to_string(),
                    access: Access::Read,
                    from: Some(COCKPIT_TAB),
                },
                Duration::from_secs(5),
            )
            .await
    });

    // Wait until the address read has called `prepare([existing_prov, new_prov])` and entered `run`.
    read_started.notified().await;
    let prepares_before = h.synthetic.prepare_calls().len();
    assert_eq!(prepares_before, 1);
    assert_eq!(h.synthetic.prepare_calls()[0].len(), 2);

    // Launch a concurrent `call` on `googlecalendar/work`. Its `prepare` MUST WAIT for the read!
    let c_call = h.connectors.clone();
    let call_task = tokio::spawn(async move {
        c_call
            .call(
                Call {
                    action: "GOOGLECALENDAR_EVENTS_LIST".to_string(),
                    account: "work".to_string(),
                    input: json!({}),
                    key: None,
                    after_check: false,
                },
                || Ok(()),
            )
            .await
    });
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert_eq!(
        h.synthetic.prepare_calls().len(),
        prepares_before,
        "concurrent call's prepare must wait while address read holds prepare_lock.write()"
    );

    // Release the address read -> both the address read AND the concurrent call succeed!
    read_release.notify_one();
    let connected = connect_task.await??;
    match connected {
        ConnectState::Connected(acc) => {
            assert_eq!(acc.address.as_deref(), Some("inbox@example.test"));
            assert!(acc.address_confirmed);
        }
        other => panic!("expected Connected, got {other:?}"),
    }
    let called = call_task.await??;
    assert!(matches!(called, Called::Done { .. }));
    assert_eq!(h.identity_read_count(), 1);
    // The concurrent call's `prepare` contained ONLY connected accounts (it ran after the read;
    // since `existing_prov` was the only active local row when `call` snapshotted, it prepared `[existing_prov]`).
    let last_prepare = h
        .synthetic
        .prepare_calls()
        .last()
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("missing prepare"))?;
    assert!(last_prepare.contains(&existing_prov));

    // Listing again still makes 0 additional identity reads.
    let _ = h.connectors.overview(None).await?;
    assert_eq!(h.identity_read_count(), 1);

    // Failed read with address-shaped display string -> finishes sign-in, unconfirmed address kept.
    h.synthetic.push_action_outcome(
        "GMAIL_GET_PROFILE",
        SyntheticOutcome::RefuseBeforeRun {
            kind: RejectKind::RateLimit,
            message: "429".to_string(),
        },
    );
    h.synthetic.push_link_outcome(SyntheticLinkOutcome::Finish {
        display: Some("fallback@example.test".to_string()),
        confirmed_address: Some("confirmed-later@example.test".to_string()),
    });
    let fallback_res = h
        .connectors
        .connect(
            ConnectAsk::ByPerson {
                connector: "gmail".to_string(),
                label: "fallback".to_string(),
                access: Access::Read,
                from: Some(COCKPIT_TAB),
            },
            Duration::from_secs(5),
        )
        .await?;
    let fallback_id = match fallback_res {
        ConnectState::Connected(acc) => {
            assert_eq!(acc.address.as_deref(), Some("fallback@example.test"));
            assert!(!acc.address_confirmed);
            acc.id
        }
        other => panic!("expected Connected, got {other:?}"),
    };
    assert_eq!(h.identity_read_count(), 2);

    // `check_address` makes exactly one more read and upgrades to confirmed!
    let ov_checked = h.connectors.check_address(&fallback_id).await?;
    assert_eq!(h.identity_read_count(), 3);
    let fb_acc = ov_checked
        .connectors
        .iter()
        .find(|c| c.id == "gmail")
        .and_then(|c| c.accounts.iter().find(|a| a.id == fallback_id.as_str()))
        .ok_or_else(|| anyhow::anyhow!("fallback account missing"))?;
    assert_eq!(
        fb_acc.address.as_deref(),
        Some("confirmed-later@example.test")
    );
    assert!(fb_acc.address_confirmed);

    // Empty reply + non-address display string ("Alice Smith") -> finishes with no address.
    h.synthetic.push_link_outcome(SyntheticLinkOutcome::Finish {
        display: Some("Alice Smith".to_string()),
        confirmed_address: None,
    });
    let empty_res = h
        .connectors
        .connect(
            ConnectAsk::ByPerson {
                connector: "gmail".to_string(),
                label: "empty".to_string(),
                access: Access::Read,
                from: Some(COCKPIT_TAB),
            },
            Duration::from_secs(5),
        )
        .await?;
    match empty_res {
        ConnectState::Connected(acc) => {
            assert_eq!(acc.address, None);
            assert!(!acc.address_confirmed);
        }
        other => panic!("expected Connected, got {other:?}"),
    }
    assert_eq!(h.identity_read_count(), 4);

    // Connector without an `IDENTITY_READS` entry (`slack`) -> finishes with 0 reads.
    h.synthetic.push_link_outcome(SyntheticLinkOutcome::Finish {
        display: Some("ops@example.test".to_string()),
        confirmed_address: None,
    });
    let slack_res = h
        .connectors
        .connect(
            ConnectAsk::ByPerson {
                connector: "slack".to_string(),
                label: "ops".to_string(),
                access: Access::Read,
                from: Some(COCKPIT_TAB),
            },
            Duration::from_secs(5),
        )
        .await?;
    match slack_res {
        ConnectState::Connected(acc) => {
            assert_eq!(acc.address.as_deref(), Some("ops@example.test"));
            assert!(!acc.address_confirmed);
        }
        other => panic!("expected Connected, got {other:?}"),
    }
    assert_eq!(
        h.identity_read_count(),
        4,
        "slack has no IDENTITY_READS entry"
    );

    // Constant off (`auto_address_read: false`): ZERO identity reads on sign-in!
    let waits_off = Waits {
        auto_address_read: false,
        ..fast_waits()
    };
    let h_off = Harness::with_options(RULES, waits_off, FakePersonTabs::new(), true).await?;
    h_off
        .synthetic
        .push_link_outcome(SyntheticLinkOutcome::Finish {
            display: Some("unconfirmed@example.test".to_string()),
            confirmed_address: Some("ignored@example.test".to_string()),
        });
    let off_res = h_off
        .connectors
        .connect(
            ConnectAsk::ByPerson {
                connector: "gmail".to_string(),
                label: "work".to_string(),
                access: Access::Read,
                from: Some(COCKPIT_TAB),
            },
            Duration::from_secs(5),
        )
        .await?;
    match off_res {
        ConnectState::Connected(acc) => {
            assert_eq!(acc.address.as_deref(), Some("unconfirmed@example.test"));
            assert!(!acc.address_confirmed);
        }
        other => panic!("expected Connected, got {other:?}"),
    }
    assert_eq!(h_off.identity_read_count(), 0);
    Ok(())
}

// =========================================================================
// 10. Reconnect table (7.5), 5-account limit & Ultrafast plan bypass,
//     standing-access guard, answers (same/different/no access), needs_sign_in
// =========================================================================

#[tokio::test]
async fn reconnect_confirmed_equal_at_five_account_limit_and_ultrafast_keeps_id_and_ledger()
-> anyhow::Result<()> {
    let gated_rules = PlanRules {
        use_connectors: Tier::Free,
        extra_accounts: Tier::Ultrafast,
        changes: Tier::Free,
    };
    let h = Harness::with_options(gated_rules, fast_waits(), FakePersonTabs::new(), true).await?;

    // Seed 5 accounts on googlecalendar (at the 5-account limit!), with `work` connected first
    // so we can record a change in the ledger, then expire `work`.
    let (work_id, old_work_prov) = h
        .seed_account(
            "googlecalendar",
            "work",
            Some("work@example.test"),
            true,
            ProviderAccountStatus::Active,
            Access::ReadAndChange,
            false,
        )
        .await?;
    for i in 2..=5 {
        h.seed_account(
            "googlecalendar",
            &format!("acct-{i}"),
            Some(&format!("acct-{i}@example.test")),
            true,
            ProviderAccountStatus::Active,
            Access::Read,
            false,
        )
        .await?;
    }

    // Make a change before reconnect.
    let first_change = h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "work".to_string(),
                input: json!({
                    "summary": "Movie",
                    "start_datetime": "2026-12-26T20:00:00"
                }),
                key: Some("movie:42".to_string()),
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    assert!(matches!(first_change, Called::Done { .. }));

    // Expire `work`.
    h.synthetic
        .set_account_status(&old_work_prov, ProviderAccountStatus::Expired);
    h.synthetic.push_link_outcome(SyntheticLinkOutcome::Finish {
        display: Some("work@example.test".to_string()),
        confirmed_address: Some("work@example.test".to_string()),
    });

    // Reconnect succeeds with NO question despite 5 accounts and extra_accounts=Ultrafast!
    let reconnected = h
        .connectors
        .connect(
            ConnectAsk::Reconnect {
                account: work_id.clone(),
                access: Access::ReadAndChange,
                from: Some(COCKPIT_TAB),
            },
            Duration::from_secs(5),
        )
        .await?;
    match reconnected {
        ConnectState::Connected(acc) => {
            assert_eq!(acc.id, work_id);
            assert_eq!(acc.label, "work");
            assert_eq!(acc.access, Access::ReadAndChange);
            assert!(acc.address_confirmed);
        }
        other => panic!("expected immediate Connected, got {other:?}"),
    }
    assert!(
        !h.synthetic.has_account(&old_work_prov),
        "old provider account must be deleted after reconnect"
    );

    // Earlier change STILL answers `already_done` (same local id!).
    let repeat = h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "work".to_string(),
                input: json!({
                    "summary": "Movie",
                    "start_datetime": "2026-12-26T20:00:00"
                }),
                key: Some("movie:42".to_string()),
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    assert!(matches!(repeat, Called::AlreadyDone { .. }));
    Ok(())
}

#[tokio::test]
async fn standing_access_guard_and_confirm_identity_answers_and_needs_sign_in() -> anyhow::Result<()>
{
    let h = Harness::new().await?;

    // 1. Standing-access guard: `work` expired, ReadAndChange, 0 changes in last 24h,
    //    new sign-in address cannot be confirmed -> waits in `confirm_identity`, `work` stays
    //    expired, call refused, Cancel deletes new account.
    let (work_id, _old_work_prov) = h
        .seed_account(
            "googlecalendar",
            "work",
            Some("work@example.test"),
            true,
            ProviderAccountStatus::Expired,
            Access::ReadAndChange,
            false,
        )
        .await?;

    // Also test when provider's display string equals the old address (unconfirmed!).
    h.synthetic.push_link_outcome(SyntheticLinkOutcome::Finish {
        display: Some("work@example.test".to_string()),
        confirmed_address: None,
    });
    h.connectors
        .connect(
            ConnectAsk::Reconnect {
                account: work_id.clone(),
                access: Access::ReadAndChange,
                from: Some(COCKPIT_TAB),
            },
            Duration::ZERO,
        )
        .await?;
    let pending_unconfirmed = h
        .synthetic
        .latest_linked_account_id()
        .ok_or_else(|| anyhow::anyhow!("missing pending"))?;

    wait_until(|| async {
        h.connectors
            .overview(None)
            .await
            .ok()
            .and_then(|ov| ov.request)
            .is_some_and(|r| r.status == ConnectorRequestStatus::ConfirmIdentity)
    })
    .await?;

    let ov = h.connectors.overview(None).await?;
    let req = ov
        .request
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("missing req"))?;
    assert_eq!(req.question, Some(ConnectorIdentityQuestion::SameAccount));
    assert_eq!(req.recent_changes, Some(0));
    assert_eq!(
        req.signed_in.as_ref().and_then(|s| s.address.as_deref()),
        Some("work@example.test")
    );
    assert_eq!(req.signed_in.as_ref().map(|s| s.confirmed), Some(false));

    // While waiting in confirm_identity, `work` stays expired and call is refused (and next
    // call's prepare excludes the unconfirmed pending account).
    let called = h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_EVENTS_LIST".to_string(),
                account: "work".to_string(),
                input: json!({}),
                key: None,
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    assert!(matches!(
        called,
        Called::NeedsAccount {
            reason: NeedsAccountReason::Expired,
            ..
        }
    ));

    // Answer without `access` is refused!
    let req_id = RequestId::new(req.id.clone());
    assert!(matches!(
        h.connectors
            .confirm(
                &req_id,
                Confirm::Account {
                    same: true,
                    access: None,
                },
            )
            .await,
        Err(ConnectorError::Refused {
            kind: Refusal::InvalidInput,
            ..
        })
    ));

    // Cancel deletes the new provider account and leaves `work` expired.
    h.connectors.cancel(&req_id).await?;
    assert!(!h.synthetic.has_account(&pending_unconfirmed));
    let work_after_cancel = h
        .connectors
        .db_for_test()
        .find_account_by_id(work_id.as_str())
        .await?
        .ok_or_else(|| anyhow::anyhow!("work row missing"))?;
    assert_eq!(work_after_cancel.id, work_id.as_str());

    // 2. Connector without an address read (`slack`) always asks `confirm_identity`, even when
    //    display matches old display.
    let (slack_id, _old_slack_prov) = h
        .seed_account(
            "slack",
            "team",
            Some("team@example.test"),
            false,
            ProviderAccountStatus::Expired,
            Access::ReadAndChange,
            false,
        )
        .await?;
    h.synthetic.push_link_outcome(SyntheticLinkOutcome::Finish {
        display: Some("team@example.test".to_string()),
        confirmed_address: None,
    });
    h.connectors
        .connect(
            ConnectAsk::Reconnect {
                account: slack_id.clone(),
                access: Access::ReadAndChange,
                from: Some(COCKPIT_TAB),
            },
            Duration::ZERO,
        )
        .await?;
    wait_until(|| async {
        h.connectors
            .overview(None)
            .await
            .ok()
            .and_then(|ov| ov.request)
            .is_some_and(|r| r.status == ConnectorRequestStatus::ConfirmIdentity)
    })
    .await?;
    let slack_req = h
        .connectors
        .overview(None)
        .await?
        .request
        .ok_or_else(|| anyhow::anyhow!("missing slack req"))?;
    assert_eq!(
        slack_req.question,
        Some(ConnectorIdentityQuestion::SameAccount)
    );
    // Answer "Same account" with Read -> keeps local id!
    h.connectors
        .confirm(
            &RequestId::new(slack_req.id),
            Confirm::Account {
                same: true,
                access: Some(Access::Read),
            },
        )
        .await?;
    let slack_row = h
        .connectors
        .db_for_test()
        .find_account_by_id(slack_id.as_str())
        .await?
        .ok_or_else(|| anyhow::anyhow!("slack row missing"))?;
    assert_eq!(slack_row.id, slack_id.as_str());
    assert_eq!(slack_row.access, AccountAccess::Read);

    // 3. 25 synthetic hours after a change -> still asks `confirm_identity` with `recentChanges: 0`,
    //    and confirmed different address asks `different_account` with both addresses; answering
    //    "different account" with Read creates a new local id, drops old ledger, refuses change!
    let (cal_id, cal_prov) = h
        .seed_account(
            "googlecalendar",
            "events",
            Some("old-cal@example.test"),
            true,
            ProviderAccountStatus::Active,
            Access::ReadAndChange,
            false,
        )
        .await?;
    let ev_done = h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "events".to_string(),
                input: json!({
                    "summary": "Standup",
                    "start_datetime": "2026-12-26T10:00:00"
                }),
                key: Some("standup:1".to_string()),
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    assert!(matches!(ev_done, Called::Done { .. }));

    // Age writes by 25 synthetic hours AND expire via 422 refusal while provider still says Active!
    h.connectors
        .db_for_test()
        .age_writes_by_ms(25 * 60 * 60 * 1000)
        .await?;
    h.synthetic.push_action_outcome(
        "GOOGLECALENDAR_EVENTS_LIST",
        SyntheticOutcome::RefuseBeforeRun {
            kind: RejectKind::AccountState,
            message: "revoked upstream".to_string(),
        },
    );
    let refused = h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_EVENTS_LIST".to_string(),
                account: "events".to_string(),
                input: json!({}),
                key: None,
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    assert!(matches!(
        refused,
        Called::NeedsAccount {
            reason: NeedsAccountReason::Expired,
            ..
        }
    ));

    // Even though provider list STILL says Active, `overview` shows `expired` and `connect` opens a reconnect!
    let ov_refused = h.connectors.overview(None).await?;
    let ev_acc = ov_refused
        .connectors
        .iter()
        .find(|c| c.id == "googlecalendar")
        .and_then(|c| c.accounts.iter().find(|a| a.label == "events"))
        .ok_or_else(|| anyhow::anyhow!("events account missing"))?;
    assert_eq!(ev_acc.status, ConnectorAccountStatus::Expired);

    let agent_reconn = h
        .connectors
        .connect(
            ConnectAsk::ByAgent {
                connector: "googlecalendar".to_string(),
                label: "events".to_string(),
                reason: Some("Reconnect".to_string()),
                asked_by: Some("Claude Code".to_string()),
                session: SessionId::new("s-reconn"),
            },
            Duration::ZERO,
        )
        .await?;
    let reconn_req_id = match agent_reconn {
        ConnectState::Waiting(r) => {
            assert_eq!(r.account_id.as_deref(), Some(cal_id.as_str()));
            RequestId::new(r.id)
        }
        other => panic!("expected Waiting reconnect, got {other:?}"),
    };

    // Sign in as a confirmed DIFFERENT account!
    h.synthetic
        .push_link_outcome(SyntheticLinkOutcome::DifferentAddress {
            address: "new-cal@example.test".to_string(),
            display: Some("new-cal@example.test".to_string()),
        });
    h.connectors
        .confirm(
            &reconn_req_id,
            Confirm::Continue {
                access: Access::ReadAndChange,
                from: Some(COCKPIT_TAB),
            },
        )
        .await?;
    wait_until(|| async {
        h.connectors
            .overview(None)
            .await
            .ok()
            .and_then(|ov| ov.request)
            .is_some_and(|r| r.status == ConnectorRequestStatus::ConfirmIdentity)
    })
    .await?;

    let ov_diff = h.connectors.overview(None).await?;
    let req_diff = ov_diff
        .request
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("missing diff req"))?;
    assert_eq!(
        req_diff.question,
        Some(ConnectorIdentityQuestion::DifferentAccount)
    );
    assert_eq!(
        req_diff
            .previous
            .as_ref()
            .and_then(|p| p.address.as_deref()),
        Some("old-cal@example.test")
    );
    assert_eq!(
        req_diff
            .signed_in
            .as_ref()
            .and_then(|s| s.address.as_deref()),
        Some("new-cal@example.test")
    );
    assert_eq!(req_diff.recent_changes, Some(0));

    // Answer "a different account" with Read only!
    let ov_swapped = h
        .connectors
        .confirm(
            &reconn_req_id,
            Confirm::Account {
                same: false,
                access: Some(Access::Read),
            },
        )
        .await?;
    assert!(!h.synthetic.has_account(&cal_prov));
    let new_ev_acc = ov_swapped
        .connectors
        .iter()
        .find(|c| c.id == "googlecalendar")
        .and_then(|c| c.accounts.iter().find(|a| a.label == "events"))
        .ok_or_else(|| anyhow::anyhow!("new events account missing"))?;
    assert_ne!(
        new_ev_acc.id,
        cal_id.as_str(),
        "different account must get a new local id"
    );
    assert_eq!(new_ev_acc.access, ConnectorAccess::Read);

    // Change is now refused with `changes_off`!
    let blocked_change = h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "events".to_string(),
                input: json!({
                    "summary": "Standup",
                    "start_datetime": "2026-12-26T10:00:00"
                }),
                key: Some("standup:1".to_string()),
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    assert!(matches!(
        blocked_change,
        Called::NeedsAccount {
            reason: NeedsAccountReason::ChangesOff,
            ..
        }
    ));

    // Even after switching access back to ReadAndChange, the earlier change does NOT answer `already_done`!
    h.connectors
        .set_access(
            &AccountId::new(new_ev_acc.id.clone()),
            Access::ReadAndChange,
        )
        .await?;
    let runs_before = h.synthetic.run_count();
    let fresh_change = h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "events".to_string(),
                input: json!({
                    "summary": "Standup",
                    "start_datetime": "2026-12-26T10:00:00"
                }),
                key: Some("standup:1".to_string()),
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    assert!(matches!(fresh_change, Called::Done { .. }));
    assert_eq!(h.synthetic.run_count(), runs_before + 1);
    Ok(())
}

// =========================================================================
// 11. Rename (local only, zero provider calls, ledger preserved)
// =========================================================================

#[tokio::test]
async fn rename_enforces_label_rule_is_local_only_and_preserves_ledger() -> anyhow::Result<()> {
    let h = Harness::new().await?;

    let (work_id, _) = h
        .seed_account(
            "googlecalendar",
            "work",
            Some("work@example.test"),
            true,
            ProviderAccountStatus::Active,
            Access::ReadAndChange,
            false,
        )
        .await?;
    let (_personal_id, _) = h
        .seed_account(
            "googlecalendar",
            "personal",
            Some("personal@example.test"),
            true,
            ProviderAccountStatus::Active,
            Access::Read,
            false,
        )
        .await?;

    // Record a change under "work".
    let done = h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "work".to_string(),
                input: json!({
                    "summary": "Sync",
                    "start_datetime": "2026-12-26T11:00:00"
                }),
                key: Some("sync:1".to_string()),
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    assert!(matches!(done, Called::Done { .. }));

    // Clear recorded requests — rename MUST record ZERO provider requests!
    h.synthetic.clear_requests();

    for bad in [
        "",
        "1bad",
        "Bad",
        "bad_1",
        "-bad",
        "abcdefghijklmnopqrstuvwxy",
    ] {
        assert!(
            matches!(
                h.connectors.rename(&work_id, bad).await,
                Err(ConnectorError::Refused {
                    kind: Refusal::InvalidLabel,
                    ..
                })
            ),
            "expected InvalidLabel for {bad:?}"
        );
    }

    assert!(matches!(
        h.connectors.rename(&work_id, "personal").await,
        Err(ConnectorError::Refused {
            kind: Refusal::LabelTaken,
            ..
        })
    ));

    let ov = h.connectors.rename(&work_id, "office").await?;
    assert!(
        h.synthetic.requests().is_empty(),
        "rename must record zero provider requests, got {:?}",
        h.synthetic.requests()
    );
    let gcal = ov
        .connectors
        .iter()
        .find(|c| c.id == "googlecalendar")
        .ok_or_else(|| anyhow::anyhow!("gcal missing"))?;
    let renamed = gcal
        .accounts
        .iter()
        .find(|a| a.id == work_id.as_str())
        .ok_or_else(|| anyhow::anyhow!("renamed row missing"))?;
    assert_eq!(renamed.label, "office");

    // Local id and ledger rows still match afterwards: repeating under "office" returns `already_done`!
    let repeat = h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "office".to_string(),
                input: json!({
                    "summary": "Sync",
                    "start_datetime": "2026-12-26T11:00:00"
                }),
                key: Some("sync:1".to_string()),
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    assert!(matches!(repeat, Called::AlreadyDone { .. }));
    Ok(())
}

// =========================================================================
// 12. Disconnect through `removing`, retries, label reuse, sibling untouched
// =========================================================================

#[tokio::test]
async fn disconnect_marks_removing_before_provider_retries_failure_allows_label_reuse_and_keeps_siblings()
-> anyhow::Result<()> {
    // Also verify disconnect is never plan-gated even when all PlanRules are Ultrafast!
    let all_gated = PlanRules {
        use_connectors: Tier::Ultrafast,
        extra_accounts: Tier::Ultrafast,
        changes: Tier::Ultrafast,
    };
    let h = Harness::with_options(all_gated, fast_waits(), FakePersonTabs::new(), true).await?;

    let (work_id, work_prov) = h
        .seed_account(
            "gmail",
            "work",
            Some("shared@example.test"),
            true,
            ProviderAccountStatus::Active,
            Access::ReadAndChange,
            false,
        )
        .await?;
    // Sibling account on the same connector AND the same address!
    let (sibling_id, sibling_prov) = h
        .seed_account(
            "gmail",
            "sibling",
            Some("shared@example.test"),
            true,
            ProviderAccountStatus::Active,
            Access::Read,
            false,
        )
        .await?;
    // Seed a ledger row for `work` to verify it is purged once disconnect succeeds.
    h.connectors
        .db_for_test()
        .claim_write(claw_server::db::connectors::ClaimWrite {
            intent: "intent-work-1",
            account_id: work_id.as_str(),
            connector: "gmail",
            action: "GMAIL_SEND_EMAIL",
            input_hash: "hash1",
            after_check: false,
            now_ms: 1_700_000_000_000,
            sending_stale_ms: 90_000,
        })
        .await?;

    // Gate `provider.delete` to prove the row is ALREADY `removing` and unusable BEFORE provider runs!
    let del_started = Arc::new(Notify::new());
    let del_release = Arc::new(Notify::new());
    h.synthetic
        .gate_next_delete(del_started.clone(), del_release.clone());
    // Make the first delete fail so the row stays `removing` and gets retried!
    h.synthetic
        .push_delete_outcome(Err(ProviderError::Unclear("503 upstream".to_string())));

    let c_disc = h.connectors.clone();
    let work_id_clone = work_id.clone();
    let disc_task = tokio::spawn(async move { c_disc.disconnect(&work_id_clone).await });

    del_started.notified().await;
    // Row is ALREADY `removing` in DB while provider.delete has not even returned!
    let mid_row = h
        .connectors
        .db_for_test()
        .find_account_by_id(work_id.as_str())
        .await?
        .ok_or_else(|| anyhow::anyhow!("row missing mid-delete"))?;
    assert_eq!(mid_row.state, AccountRowState::Removing);

    del_release.notify_one();
    let ov_removing = disc_task.await??;
    let gmail_rem = ov_removing
        .connectors
        .iter()
        .find(|c| c.id == "gmail")
        .ok_or_else(|| anyhow::anyhow!("gmail missing"))?;
    let work_view = gmail_rem
        .accounts
        .iter()
        .find(|a| a.id == work_id.as_str())
        .ok_or_else(|| anyhow::anyhow!("removing account missing"))?;
    assert_eq!(work_view.status, ConnectorAccountStatus::Removing);

    // Wait for automatic retry to succeed and drop both the row and its ledger rows!
    wait_until(|| async {
        h.connectors
            .db_for_test()
            .find_account_by_id(work_id.as_str())
            .await
            .ok()
            .flatten()
            .is_none()
    })
    .await?;
    assert!(!h.synthetic.has_account(&work_prov));
    assert!(h.connectors.list_writes_for_test().await?.is_empty());

    // Sibling account of the same connector and same address is completely untouched!
    assert!(h.synthetic.has_account(&sibling_prov));
    assert!(
        h.connectors
            .db_for_test()
            .find_account_by_id(sibling_id.as_str())
            .await?
            .is_some()
    );

    // Now test connecting a NEW account under the SAME label while old row is STILL `removing`!
    let h2 = Harness::new().await?;
    let (old_work_id, _old_prov) = h2
        .seed_account(
            "gmail",
            "work",
            Some("old@example.test"),
            true,
            ProviderAccountStatus::Active,
            Access::Read,
            false,
        )
        .await?;
    // Queue several failures so `old_work_id` stays `removing` while we connect a new `work`!
    for _ in 0..20 {
        h2.synthetic
            .push_delete_outcome(Err(ProviderError::Unclear("offline".to_string())));
    }
    let ov_rem2 = h2.connectors.disconnect(&old_work_id).await?;
    assert_eq!(
        ov_rem2
            .connectors
            .iter()
            .find(|c| c.id == "gmail")
            .and_then(|c| c.accounts.first())
            .map(|a| a.status),
        Some(ConnectorAccountStatus::Removing)
    );
    // Call naming `work` returns NotConnected while removing.
    let call_rem = h2
        .connectors
        .call(
            Call {
                action: "GMAIL_FETCH_EMAILS".to_string(),
                account: "work".to_string(),
                input: json!({}),
                key: None,
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    assert!(matches!(
        call_rem,
        Called::NeedsAccount {
            reason: NeedsAccountReason::NotConnected,
            ..
        }
    ));

    // Connecting a NEW account under label `work` succeeds while the old row is still `removing`!
    h2.synthetic
        .push_link_outcome(SyntheticLinkOutcome::Finish {
            display: Some("fresh@example.test".to_string()),
            confirmed_address: Some("fresh@example.test".to_string()),
        });
    let connected_new = h2
        .connectors
        .connect(
            ConnectAsk::ByPerson {
                connector: "gmail".to_string(),
                label: "work".to_string(),
                access: Access::Read,
                from: Some(COCKPIT_TAB),
            },
            Duration::from_secs(5),
        )
        .await?;
    match connected_new {
        ConnectState::Connected(acc) => {
            assert_ne!(acc.id, old_work_id);
            assert_eq!(acc.label, "work");
            assert_eq!(acc.address.as_deref(), Some("fresh@example.test"));
        }
        other => panic!("expected Connected over removing label, got {other:?}"),
    }
    Ok(())
}

// =========================================================================
// 13. No adoption, no sweeping; Rebuild registry forgets in-memory request
// =========================================================================

#[tokio::test]
async fn untracked_provider_account_is_never_shown_usable_or_deleted_and_rebuild_starts_fresh()
-> anyhow::Result<()> {
    let h = Harness::new().await?;

    let untracked = ProviderAccountId::new("ca_untracked_stray");
    h.synthetic.add_account(
        DEFAULT_PROJECT,
        DEFAULT_HOSTED_USER,
        ProviderAccount {
            id: untracked.clone(),
            connector: "gmail".to_string(),
            status: ProviderAccountStatus::Active,
            disabled: false,
            display: Some("stray@example.test".to_string()),
        },
        Some("stray@example.test".to_string()),
    );

    // Empty database: never appears in overview, never usable, never deleted.
    let ov_empty = h.connectors.overview(None).await?;
    let serialized = serde_json::to_string(&ov_empty)?;
    assert!(!serialized.contains("ca_untracked_stray"));
    assert!(!serialized.contains("stray@example.test"));
    assert!(h.synthetic.has_account(&untracked));

    // With a link in flight: untracked still never appears or gets deleted!
    let asked = h
        .connectors
        .connect(
            ConnectAsk::ByAgent {
                connector: "gmail".to_string(),
                label: "work".to_string(),
                reason: None,
                asked_by: None,
                session: SessionId::new("s-stray"),
            },
            Duration::ZERO,
        )
        .await?;
    let req_id = match asked {
        ConnectState::Waiting(r) => RequestId::new(r.id),
        other => panic!("expected Waiting, got {other:?}"),
    };
    h.connectors
        .confirm(
            &req_id,
            Confirm::Continue {
                access: Access::Read,
                from: Some(COCKPIT_TAB),
            },
        )
        .await?;
    let ov_inflight = h.connectors.overview(None).await?;
    assert!(!serde_json::to_string(&ov_inflight)?.contains("ca_untracked_stray"));
    assert!(h.synthetic.has_account(&untracked));

    // Drop and rebuild `Connectors` on the same DB: in-memory request is gone,
    // repeated ask starts a fresh request with a new id!
    let db = h.db.clone();
    let synthetic = h.synthetic.clone();
    let rebuilt = Connectors::new(Deps {
        db,
        tabs: Arc::new(FakePersonTabs::new()),
        billing: Billing::for_test(true),
        rules: RULES,
        waits: fast_waits(),
        hosted_provider_factory: Some(synthetic.hosted_factory()),
        cancel: CancellationToken::new(),
        read_dirs: Deps::static_read_dirs(vec![h.data_dir.join("Downloads")]),
    });
    assert!(rebuilt.overview(None).await?.request.is_none());
    let fresh = rebuilt
        .connect(
            ConnectAsk::ByAgent {
                connector: "gmail".to_string(),
                label: "work".to_string(),
                reason: None,
                asked_by: None,
                session: SessionId::new("s-after-restart"),
            },
            Duration::ZERO,
        )
        .await?;
    match fresh {
        ConnectState::Waiting(r) => assert_ne!(r.id, req_id.as_str()),
        other => panic!("expected fresh Waiting request, got {other:?}"),
    }
    assert!(synthetic.has_account(&untracked));
    Ok(())
}

// =========================================================================
// 14. Overview contract parity, secret hygiene, BOSM-39 idle polling &
//     non-featured requested connector
// =========================================================================

#[tokio::test]
async fn overview_matches_contract_states_hides_secrets_and_is_silent_during_idle_polling()
-> anyhow::Result<()> {
    // 1. Not set up with no worker (`hosted: off`) matches fixture shape byte-for-byte.
    let no_worker_dir = tempfile::tempdir()?;
    let no_worker_db = Database::open(no_worker_dir.path().join("browserclaw.sqlite")).await?;
    let no_worker = Connectors::new(Deps {
        db: no_worker_db,
        tabs: Arc::new(FakePersonTabs::new()),
        billing: Billing::default(),
        rules: RULES,
        waits: Waits::default(),
        hosted_provider_factory: None,
        cancel: CancellationToken::new(),
        read_dirs: Deps::static_read_dirs(vec![no_worker_dir.path().join("Downloads")]),
    });
    let ov_not_set_up = no_worker.overview(None).await?;
    let fixture_not_set_up: ConnectorsOverview = serde_json::from_str(include_str!(
        "../../../contracts/claw-api/fixtures/connectors-not-set-up.json"
    ))?;
    assert_eq!(ov_not_set_up, fixture_not_set_up);

    // Hosted worker present without Ultrafast reports `not_set_up` + `needs_plan`.
    let h = Harness::with_options(RULES, Waits::default(), FakePersonTabs::new(), false).await?;
    h.synthetic.set_provider_name("Composio");
    let ov_needs_plan = h.connectors.overview(None).await?;
    assert_eq!(ov_needs_plan.setup, ConnectorsSetupState::NotSetUp);
    assert_eq!(ov_needs_plan.hosted, ConnectorsHostedState::NeedsPlan);
    assert!(
        serde_json::to_value(&ov_needs_plan)?
            .get("keySource")
            .is_none()
    );

    // Register a non-featured connector ("zendesk") to verify BOSM-39's instruction.
    h.synthetic.register_connector(ConnectorInfo {
        id: "zendesk".to_string(),
        name: "Zendesk".to_string(),
        summary: "Manage support tickets.".to_string(),
        logo_url: None,
        category: Some("Support".to_string()),
    });

    h.set_ultrafast(true).await;

    // 2. Ready empty: featured connectors appear; non-featured ("zendesk") does not yet.
    let ov_empty = h.connectors.overview(None).await?;
    assert_eq!(ov_empty.setup, ConnectorsSetupState::Ready);
    assert_eq!(ov_empty.hosted, ConnectorsHostedState::On);
    assert_eq!(ov_empty.provider_name, "Composio");
    assert_eq!(ov_empty.account_limit, 5);
    assert!(serde_json::to_value(&ov_empty)?.get("keySource").is_none());
    assert!(ov_empty.connectors.iter().any(|c| c.id == "gmail"));
    assert!(ov_empty.connectors.iter().any(|c| c.id == "googlecalendar"));
    assert!(ov_empty.connectors.iter().any(|c| c.id == "slack"));
    assert!(!ov_empty.connectors.iter().any(|c| c.id == "zendesk"));

    // 3. Query returns matching catalog connector ("zendesk").
    let ov_query = h.connectors.overview(Some("zendesk")).await?;
    assert_eq!(ov_query.connectors.len(), 1);
    assert_eq!(ov_query.connectors[0].id, "zendesk");
    assert_eq!(ov_query.connectors[0].name, "Zendesk");

    // 4. BOSM-39: idle periodic polling (5s cockpit + 30s worker over 6 minutes, well past 30s
    //    account_list_ttl) triggers ZERO provider requests!
    let (_acc_id, _prov_id) = h
        .seed_account(
            "gmail",
            "work",
            Some("work@example.test"),
            true,
            ProviderAccountStatus::Active,
            Access::ReadAndChange,
            false,
        )
        .await?;
    let _ = h.connectors.overview(None).await?;
    h.synthetic.clear_requests();
    for _ in 0..12 {
        advance_clock(Duration::from_secs(35)).await;
        let _ = h.connectors.overview(None).await?;
    }
    assert!(
        h.synthetic.requests().is_empty(),
        "idle overview(None) polling must make zero provider requests after warm-up, got {:?}",
        h.synthetic.requests()
    );

    // 5. BOSM-39: requesting a non-featured connector includes it in `overview(None).connectors`
    //    so alerts show its display name ("Zendesk") instead of its slug!
    let ask_non_featured = h
        .connectors
        .connect(
            ConnectAsk::ByAgent {
                connector: "zendesk".to_string(),
                label: "support".to_string(),
                reason: Some("Check open tickets".to_string()),
                asked_by: Some("Claude Code".to_string()),
                session: SessionId::new("s-zd"),
            },
            Duration::ZERO,
        )
        .await?;
    let zd_req_id = match ask_non_featured {
        ConnectState::Waiting(r) => RequestId::new(r.id),
        other => panic!("expected Waiting, got {other:?}"),
    };
    let ov_zd = h.connectors.overview(None).await?;
    let zd = ov_zd
        .connectors
        .iter()
        .find(|c| c.id == "zendesk")
        .ok_or_else(|| anyhow::anyhow!("requested non-featured connector must be in overview"))?;
    assert_eq!(zd.name, "Zendesk");

    // Continue -> authorizing -> check serialized overview never contains consent link or provider id!
    h.connectors
        .confirm(
            &zd_req_id,
            Confirm::Continue {
                access: Access::Read,
                from: Some(COCKPIT_TAB),
            },
        )
        .await?;
    let ov_auth = h.connectors.overview(None).await?;
    let auth_json = serde_json::to_string(&ov_auth)?;
    for forbidden in ["connect.composio.dev", "https://connect", "ca_"] {
        assert!(
            !auth_json.contains(forbidden),
            "overview serialized JSON leaked {forbidden}: {auth_json}"
        );
    }
    // Round-trip through generated OpenAPI model confirms exact contract conformance!
    let round_tripped: ConnectorsOverview = serde_json::from_str(&auth_json)?;
    assert_eq!(round_tripped, ov_auth);
    h.connectors.cancel(&zd_req_id).await?;

    // 6. Accounts ordering (accounts first, then featured) + limit_reached at 5 accounts.
    let h_order =
        Harness::with_options(RULES, Waits::default(), FakePersonTabs::new(), true).await?;
    h_order
        .seed_account(
            "slack",
            "team",
            Some("team@example.test"),
            false,
            ProviderAccountStatus::Active,
            Access::Read,
            false,
        )
        .await?;
    let ov_order = h_order.connectors.overview(None).await?;
    // `slack` has an account so it comes FIRST before `gmail` and `googlecalendar`!
    assert_eq!(ov_order.connectors[0].id, "slack");
    assert_eq!(
        ov_order.connectors[0].add_account,
        ConnectorAddAccountPolicy::Allowed
    );
    assert_eq!(ov_order.connectors[1].id, "gmail");
    assert_eq!(
        ov_order.connectors[1].add_account,
        ConnectorAddAccountPolicy::Allowed
    );

    // 5 accounts -> limit_reached!
    for i in 1..=5 {
        h_order
            .seed_account(
                "gmail",
                &format!("acc-{i}"),
                Some(&format!("acc-{i}@example.test")),
                true,
                ProviderAccountStatus::Active,
                Access::Read,
                false,
            )
            .await?;
    }
    let ov_limit = h_order.connectors.overview(None).await?;
    let gmail_lim = ov_limit
        .connectors
        .iter()
        .find(|c| c.id == "gmail")
        .ok_or_else(|| anyhow::anyhow!("gmail missing"))?;
    assert_eq!(
        gmail_lim.add_account,
        ConnectorAddAccountPolicy::LimitReached
    );

    // 7. Duplicate addresses + confirmed/unconfirmed/missing addresses.
    let h_addrs =
        Harness::with_options(RULES, Waits::default(), FakePersonTabs::new(), true).await?;
    h_addrs.synthetic.set_provider_name("Composio");
    h_addrs
        .seed_account(
            "gmail",
            "work",
            Some("shared@example.test"),
            true,
            ProviderAccountStatus::Active,
            Access::ReadAndChange,
            false,
        )
        .await?;
    h_addrs
        .seed_account(
            "gmail",
            "personal",
            Some("shared@example.test"),
            false,
            ProviderAccountStatus::Active,
            Access::Read,
            false,
        )
        .await?;
    h_addrs
        .seed_account(
            "gmail",
            "archive",
            None,
            false,
            ProviderAccountStatus::Active,
            Access::Read,
            false,
        )
        .await?;
    let ov_addrs = h_addrs.connectors.overview(None).await?;
    assert_eq!(ov_addrs.setup, ConnectorsSetupState::Ready);
    assert_eq!(ov_addrs.hosted, ConnectorsHostedState::On);
    let gmail_addrs = ov_addrs
        .connectors
        .iter()
        .find(|c| c.id == "gmail")
        .ok_or_else(|| anyhow::anyhow!("gmail missing"))?;
    assert_eq!(gmail_addrs.accounts.len(), 3);
    let by_label = |lbl: &str| {
        gmail_addrs
            .accounts
            .iter()
            .find(|a| a.label == lbl)
            .ok_or_else(|| anyhow::anyhow!("missing seeded account {lbl}"))
    };
    assert_eq!(
        by_label("work")?.address.as_deref(),
        Some("shared@example.test")
    );
    assert!(by_label("work")?.address_confirmed);
    assert_eq!(
        by_label("personal")?.address.as_deref(),
        Some("shared@example.test")
    );
    assert!(!by_label("personal")?.address_confirmed);
    assert!(by_label("archive")?.address.is_none());
    assert!(!by_label("archive")?.address_confirmed);

    // 8. Cold outage never marks an unverified local row Connected; once verified on a reachable
    //    provider, a subsequent warm outage on the same provider preserves Connected (matching
    //    connectors-unreachable.json).
    let h_unreach =
        Harness::with_options(RULES, Waits::default(), FakePersonTabs::new(), true).await?;
    h_unreach.synthetic.set_provider_name("Composio");
    h_unreach
        .seed_account(
            "gmail",
            "work",
            Some("work@example.test"),
            true,
            ProviderAccountStatus::Active,
            Access::Read,
            false,
        )
        .await?;
    h_unreach.synthetic.set_unreachable(true);
    let ov_cold_unreach = h_unreach.connectors.overview(None).await?;
    assert_eq!(ov_cold_unreach.setup, ConnectorsSetupState::Unreachable);
    let gmail_cold = ov_cold_unreach
        .connectors
        .iter()
        .find(|c| c.id == "gmail")
        .ok_or_else(|| anyhow::anyhow!("gmail missing in cold unreachable overview"))?;
    assert_eq!(gmail_cold.accounts.len(), 1);
    assert_eq!(
        gmail_cold.accounts[0].status,
        ConnectorAccountStatus::Expired
    );

    h_unreach.synthetic.set_unreachable(false);
    let ov_verified = h_unreach
        .connectors
        .overview_with_freshness(None, OverviewFreshness::Retry)
        .await?;
    assert_eq!(ov_verified.setup, ConnectorsSetupState::Ready);
    let gmail_v = ov_verified
        .connectors
        .iter()
        .find(|c| c.id == "gmail")
        .ok_or_else(|| anyhow::anyhow!("gmail missing in verified overview"))?;
    assert_eq!(
        gmail_v.accounts[0].status,
        ConnectorAccountStatus::Connected
    );

    h_unreach.synthetic.set_unreachable(true);
    let ov_unreach = h_unreach
        .connectors
        .overview_with_freshness(None, OverviewFreshness::Retry)
        .await?;
    assert_eq!(ov_unreach.setup, ConnectorsSetupState::Unreachable);
    let gmail_u = ov_unreach
        .connectors
        .iter()
        .find(|c| c.id == "gmail")
        .ok_or_else(|| anyhow::anyhow!("gmail missing in warm unreachable overview"))?;
    assert_eq!(gmail_u.accounts.len(), 1);
    assert_eq!(
        gmail_u.accounts[0].status,
        ConnectorAccountStatus::Connected
    );

    // 9. Ending Ultrafast flips overview to not_set_up + needs_plan while keeping SQLite rows intact.
    h_unreach.synthetic.set_unreachable(false);
    h_unreach.set_ultrafast(false).await;
    let ov_lost = h_unreach.connectors.overview(None).await?;
    assert_eq!(ov_lost.setup, ConnectorsSetupState::NotSetUp);
    assert_eq!(ov_lost.hosted, ConnectorsHostedState::NeedsPlan);
    assert!(ov_lost.connectors.is_empty());

    h_unreach.set_ultrafast(true).await;
    let ov_back = h_unreach.connectors.overview(None).await?;
    assert_eq!(ov_back.setup, ConnectorsSetupState::Ready);
    assert_eq!(ov_back.hosted, ConnectorsHostedState::On);
    let gmail_back = ov_back
        .connectors
        .iter()
        .find(|c| c.id == "gmail")
        .ok_or_else(|| anyhow::anyhow!("gmail missing after plan return"))?;
    assert_eq!(gmail_back.accounts.len(), 1);
    assert_eq!(
        gmail_back.accounts[0].status,
        ConnectorAccountStatus::Connected
    );
    Ok(())
}

// =========================================================================
// 15. Stop hook composition, AppState single Connectors, and /api/v1/help/events
// =========================================================================

fn test_config(root: &std::path::Path) -> Arc<Config> {
    Arc::new(Config {
        server_port: 9200,
        cdp_port: 49337,
        proxy_port: None,
        resources_dir: root.join("resources"),
        browserclaw_dir: root.join("browserclaw"),
        session_idle: Duration::from_secs(300),
        session_complete_idle: Duration::from_secs(300),
        mcp_transport_idle: Duration::from_secs(300),
        session_retention: Duration::from_secs(7_200),
        session_sweep_interval: Duration::from_secs(60),
        replay_retention_days: 7,
        dev_mode: false,
        native: Default::default(),
        behavior: Default::default(),
        behavior_ignored: Vec::new(),
    })
}

fn take_sse_event(buf: &mut Vec<u8>) -> Option<Vec<u8>> {
    for (idx, window) in buf.windows(2).enumerate() {
        if window == b"\n\n" {
            let event = buf.drain(..idx).collect();
            buf.drain(..2);
            return Some(event);
        }
    }
    None
}

#[tokio::test]
async fn app_state_holds_connectors_composes_stop_hook_and_ticks_help_events() -> anyhow::Result<()>
{
    let dir = tempfile::tempdir()?;
    let state = AppState::new_with_home(test_config(dir.path()), dir.path().join("home")).await?;

    // With no key saved, `configured()` is false and server starts as today.
    assert!(!state.connectors.configured());
    let ov = state.connectors.overview(None).await?;
    assert_eq!(ov.setup, ConnectorsSetupState::NotSetUp);

    // Subscribe to `/api/v1/help/events` SSE stream!
    let router = build_router(state.clone());
    let request = Request::builder()
        .method("GET")
        .uri("/api/v1/help/events")
        .header(header::HOST, "localhost")
        .header(header::ACCEPT, "text/event-stream")
        .body(Body::empty())?;
    let response = router.oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let mut body = response.into_body().into_data_stream();
    let mut pending = Vec::new();
    let mut next_version = async || -> anyhow::Result<u64> {
        loop {
            if let Some(event) = take_sse_event(&mut pending) {
                let text = std::str::from_utf8(&event)?;
                if !text.lines().any(|l| l == "event: help") {
                    continue;
                }
                let data = text
                    .lines()
                    .find_map(|l| l.strip_prefix("data: "))
                    .ok_or_else(|| anyhow::anyhow!("missing data line in {text:?}"))?;
                let parsed: Value = serde_json::from_str(data)?;
                return parsed["version"]
                    .as_u64()
                    .ok_or_else(|| anyhow::anyhow!("missing version in {parsed}"));
            }
            let chunk = tokio::time::timeout(Duration::from_secs(5), body.next())
                .await?
                .ok_or_else(|| anyhow::anyhow!("stream ended"))??;
            pending.extend_from_slice(&chunk);
        }
    };

    let v0 = next_version().await?;

    // Build an AppState-equivalent composed stop-hook test with synthetic provider so we can
    // exercise BOTH `HelpRegistry` AND `Connectors` through real `Sessions` teardowns!
    let h = Harness::new().await?;

    // Swap `connectors` on a cloned AppState with our synthetic hosted `Connectors` to verify
    // `help_events` SSE ticking on real request transitions.
    let mut state_with_synth = state.clone();
    state_with_synth.connectors = Arc::new(h.connectors.clone());
    let router2 = build_router(state_with_synth.clone());
    let resp2 = router2
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/help/events")
                .header(header::HOST, "localhost")
                .header(header::ACCEPT, "text/event-stream")
                .body(Body::empty())?,
        )
        .await?;
    let mut body2 = resp2.into_body().into_data_stream();
    let mut pending2 = Vec::new();
    let mut next_ver2 = async || -> anyhow::Result<u64> {
        loop {
            if let Some(event) = take_sse_event(&mut pending2) {
                let text = std::str::from_utf8(&event)?;
                if !text.lines().any(|l| l == "event: help") {
                    continue;
                }
                let data = text
                    .lines()
                    .find_map(|l| l.strip_prefix("data: "))
                    .ok_or_else(|| anyhow::anyhow!("missing data line"))?;
                let parsed: Value = serde_json::from_str(data)?;
                return parsed["version"]
                    .as_u64()
                    .ok_or_else(|| anyhow::anyhow!("missing version"));
            }
            let chunk = tokio::time::timeout(Duration::from_secs(5), body2.next())
                .await?
                .ok_or_else(|| anyhow::anyhow!("stream ended"))??;
            pending2.extend_from_slice(&chunk);
        }
    };

    let s0 = next_ver2().await?;
    // Open ask -> ticks!
    let asked = h
        .connectors
        .connect(
            ConnectAsk::ByAgent {
                connector: "gmail".to_string(),
                label: "work".to_string(),
                reason: Some("Read mail".to_string()),
                asked_by: Some("Claude Code".to_string()),
                session: SessionId::new("sse-sess"),
            },
            Duration::ZERO,
        )
        .await?;
    let req_id = match asked {
        ConnectState::Waiting(r) => RequestId::new(r.id),
        other => panic!("expected Waiting, got {other:?}"),
    };
    let s1 = next_ver2().await?;
    assert!(
        s1 > s0,
        "opening connect request must tick /api/v1/help/events"
    );

    // Change (`asked` -> `authorizing`) -> ticks!
    h.connectors
        .confirm(
            &req_id,
            Confirm::Continue {
                access: Access::Read,
                from: Some(COCKPIT_TAB),
            },
        )
        .await?;
    let s2 = next_ver2().await?;
    assert!(
        s2 > s1,
        "confirming connect request must tick /api/v1/help/events"
    );

    // End (`authorizing` -> `cancelled`) -> ticks!
    h.connectors.cancel(&req_id).await?;
    let s3 = next_ver2().await?;
    assert!(
        s3 > s2,
        "ending connect request must tick /api/v1/help/events"
    );

    // Also verify human help still ticks on original stream (`v0`).
    let help_sess = SessionId::new("help-still-works");
    state
        .help
        .open(
            &help_sess,
            HelpOpenParams {
                request_id: "h1".to_string(),
                reason: "Need login".to_string(),
                details: None,
                resume_hint: None,
                kind: None,
                browser_tab_id: Some(1),
                url: None,
                title: None,
            },
        )
        .await;
    assert!(next_version().await? > v0);

    // Also verify `Connectors::task_stopped` directly: stops `asked` for the matching session,
    // leaves another session's `asked` alone, and leaves `authorizing` alone.
    // (The full `Sessions` + `HelpRegistry` + `Connectors` stop-hook composition via
    // `register_takeovers` is verified in `app::tests::stop_hook_composes_human_help_and_connectors_by_reason`.)
    let s_other = SessionId::new("other-sess");
    let s_stop = SessionId::new("stop-sess");
    let ask_stop = h
        .connectors
        .connect(
            ConnectAsk::ByAgent {
                connector: "gmail".to_string(),
                label: "stopped".to_string(),
                reason: None,
                asked_by: Some("Claude Code".to_string()),
                session: s_stop.clone(),
            },
            Duration::ZERO,
        )
        .await?;
    assert!(matches!(ask_stop, ConnectState::Waiting(_)));
    h.connectors.task_stopped(&s_other).await;
    assert!(
        h.connectors.overview(None).await?.request.is_some(),
        "stopping an unrelated session must not cancel another session's ask"
    );
    h.connectors.task_stopped(&s_stop).await;
    assert!(
        h.connectors.overview(None).await?.request.is_none(),
        "stopping the asking session must cancel its asked request"
    );

    let ask_auth = h
        .connectors
        .connect(
            ConnectAsk::ByAgent {
                connector: "gmail".to_string(),
                label: "authorizing-label".to_string(),
                reason: None,
                asked_by: Some("Claude Code".to_string()),
                session: s_stop.clone(),
            },
            Duration::ZERO,
        )
        .await?;
    let auth_req_id = match ask_auth {
        ConnectState::Waiting(r) => RequestId::new(r.id),
        other => panic!("expected Waiting, got {other:?}"),
    };
    h.connectors
        .confirm(
            &auth_req_id,
            Confirm::Continue {
                access: Access::Read,
                from: Some(COCKPIT_TAB),
            },
        )
        .await?;
    h.connectors.task_stopped(&s_stop).await;
    assert_eq!(
        h.connectors
            .overview(None)
            .await?
            .request
            .as_ref()
            .map(|r| r.status),
        Some(ConnectorRequestStatus::Authorizing),
        "stopping the asking session must leave an authorizing request alone"
    );
    Ok(())
}

// =========================================================================
// 16. Real `EngineTabs` against a scripted browser CDP connection
//     (following `neo-http/tests/host_api/`'s ScriptedBrowser pattern)
// =========================================================================

#[derive(Clone)]
struct ScriptedWindow {
    window_id: i64,
    window_type: String,
    is_active: bool,
    legacy_dir: String,
    live_ctx: String,
}

#[derive(Clone)]
struct ScriptedTab {
    tab_id: i64,
    target_id: String,
    window_id: i64,
    url: String,
    legacy_dir: String,
    live_ctx: String,
    opener_target_id: Option<String>,
}

struct ScriptedBrowserState {
    windows: Vec<ScriptedWindow>,
    tabs: Vec<ScriptedTab>,
    next_tab_id: i64,
    next_session_id: i64,
    sessions: HashMap<String, i64>,
    calls: Vec<(String, Value)>,
    activated_tabs: Vec<i64>,
    closed_tabs: Vec<i64>,
}

struct ScriptedCdpBrowser {
    state: Mutex<ScriptedBrowserState>,
    events: broadcast::Sender<Arc<CdpEvent>>,
    targeted: TargetedEvents,
}

impl ScriptedCdpBrowser {
    fn new(windows: Vec<ScriptedWindow>, tabs: Vec<ScriptedTab>) -> Arc<Self> {
        let (events, _) = broadcast::channel(64);
        Arc::new(Self {
            state: Mutex::new(ScriptedBrowserState {
                windows,
                tabs,
                next_tab_id: 500,
                next_session_id: 1,
                sessions: HashMap::new(),
                calls: Vec::new(),
                activated_tabs: Vec::new(),
                closed_tabs: Vec::new(),
            }),
            events,
            targeted: TargetedEvents::default(),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ScriptedBrowserState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn calls(&self, method: &str) -> Vec<Value> {
        self.lock()
            .calls
            .iter()
            .filter(|(m, _)| m == method)
            .map(|(_, p)| p.clone())
            .collect()
    }

    fn remove_window(&self, window_id: i64) {
        let mut s = self.lock();
        s.windows.retain(|w| w.window_id != window_id);
        s.tabs.retain(|t| t.window_id != window_id);
    }

    fn remove_tab(&self, tab_id: i64) {
        self.lock().tabs.retain(|t| t.tab_id != tab_id);
    }

    fn open_popup(&self, opener_tab_id: i64, popup_tab_id: i64, url: &str) {
        let event = {
            let mut s = self.lock();
            let Some(opener) = s.tabs.iter().find(|t| t.tab_id == opener_tab_id).cloned() else {
                panic!("opener tab {opener_tab_id} exists");
            };
            let target_id = format!("target-{popup_tab_id}");
            s.tabs.push(ScriptedTab {
                tab_id: popup_tab_id,
                target_id: target_id.clone(),
                window_id: opener.window_id,
                url: url.to_string(),
                legacy_dir: opener.legacy_dir,
                live_ctx: opener.live_ctx.clone(),
                opener_target_id: Some(opener.target_id.clone()),
            });
            CdpEvent {
                method: "Target.targetCreated".to_string(),
                params: json!({
                    "targetInfo": {
                        "targetId": target_id,
                        "type": "page",
                        "tabId": popup_tab_id,
                        "openerId": opener.target_id,
                        "url": url,
                        "title": "Popup",
                    }
                }),
                session_id: None,
            }
        };
        if let Some(ev) = self.targeted.deliver(event) {
            let _ = self.events.send(Arc::new(ev));
        }
    }

    fn has_tab(&self, tab_id: i64) -> bool {
        self.lock().tabs.iter().any(|t| t.tab_id == tab_id)
    }

    fn tabs(&self) -> Vec<ScriptedTab> {
        self.lock().tabs.clone()
    }
}

impl CdpConnection for ScriptedCdpBrowser {
    fn send<'a>(
        &'a self,
        method: &'a str,
        params: Value,
        session: Option<&'a CdpSessionId>,
    ) -> BoxFuture<'a, Result<Value, CdpError>> {
        self.send_at_epoch(1, method, params, session)
    }

    fn send_at_epoch<'a>(
        &'a self,
        expected_epoch: u64,
        method: &'a str,
        params: Value,
        session: Option<&'a CdpSessionId>,
    ) -> BoxFuture<'a, Result<Value, CdpError>> {
        let method = method.to_string();
        let session = session.cloned();
        Box::pin(async move {
            if expected_epoch != 1 {
                return Err(CdpError::ConnectionEpochChanged {
                    expected: expected_epoch,
                    actual: 1,
                });
            }
            let mut s = self.lock();
            s.calls.push((method.clone(), params.clone()));
            match method.as_str() {
                "Browser.getTabInfo" => {
                    let tab_id = params["tabId"].as_i64().unwrap_or(-1);
                    let Some(tab) = s.tabs.iter().find(|t| t.tab_id == tab_id) else {
                        return Err(CdpError::Protocol {
                            code: -32000,
                            message: "No tab with given id".to_string(),
                        });
                    };
                    Ok(json!({
                        "tab": {
                            "tabId": tab.tab_id,
                            "targetId": tab.target_id,
                            "url": tab.url,
                            "title": "Tab",
                            "isActive": true,
                            "isLoading": false,
                            "loadProgress": 1.0,
                            "isPinned": false,
                            "isHidden": false,
                            "windowId": tab.window_id,
                            "index": 0,
                            "browserContextId": tab.legacy_dir,
                            "liveBrowserContextId": tab.live_ctx,
                        }
                    }))
                }
                "Browser.getTabs" => {
                    let tabs: Vec<Value> = s
                        .tabs
                        .iter()
                        .map(|tab| {
                            json!({
                                "tabId": tab.tab_id,
                                "targetId": tab.target_id,
                                "url": tab.url,
                                "title": "Tab",
                                "isActive": true,
                                "isLoading": false,
                                "loadProgress": 1.0,
                                "isPinned": false,
                                "isHidden": false,
                                "windowId": tab.window_id,
                                "index": 0,
                                "browserContextId": tab.legacy_dir,
                                "liveBrowserContextId": tab.live_ctx,
                            })
                        })
                        .collect();
                    Ok(json!({ "tabs": tabs }))
                }
                "Browser.getWindows" => {
                    let windows: Vec<Value> = s
                        .windows
                        .iter()
                        .map(|w| {
                            json!({
                                "windowId": w.window_id,
                                "windowType": w.window_type,
                                "bounds": { "left": 0, "top": 0, "width": 1200, "height": 800 },
                                "isActive": w.is_active,
                                "isVisible": true,
                                "tabCount": s.tabs.iter().filter(|t| t.window_id == w.window_id).count(),
                                "browserContextId": w.legacy_dir,
                                "liveBrowserContextId": w.live_ctx,
                            })
                        })
                        .collect();
                    Ok(json!({ "windows": windows }))
                }
                "Browser.createTab" => {
                    // Reject any call that passes a legacy directory name instead of a live context id!
                    if let Some(ctx) = params.get("browserContextId").and_then(Value::as_str)
                        && !s.windows.iter().any(|w| w.live_ctx == ctx)
                    {
                        return Err(CdpError::Protocol {
                            code: -32602,
                            message: format!("invalid browserContextId (not live): {ctx}"),
                        });
                    }
                    let window_id =
                        params["windowId"]
                            .as_i64()
                            .ok_or_else(|| CdpError::Protocol {
                                code: -32602,
                                message: "windowId required".to_string(),
                            })?;
                    let win = s
                        .windows
                        .iter()
                        .find(|w| w.window_id == window_id)
                        .cloned()
                        .ok_or_else(|| CdpError::Protocol {
                            code: -32000,
                            message: format!("window not found: {window_id}"),
                        })?;
                    if let Some(ctx) = params.get("browserContextId").and_then(Value::as_str)
                        && win.live_ctx != ctx
                    {
                        return Err(CdpError::Protocol {
                            code: -32602,
                            message: "browserContextId disagrees with windowId".to_string(),
                        });
                    }
                    let tab_id = s.next_tab_id;
                    s.next_tab_id += 1;
                    let target_id = format!("target-{tab_id}");
                    let url = params["url"].as_str().unwrap_or("about:blank").to_string();
                    s.tabs.push(ScriptedTab {
                        tab_id,
                        target_id: target_id.clone(),
                        window_id,
                        url: url.clone(),
                        legacy_dir: win.legacy_dir.clone(),
                        live_ctx: win.live_ctx.clone(),
                        opener_target_id: None,
                    });
                    Ok(json!({
                        "tab": {
                            "tabId": tab_id,
                            "targetId": target_id,
                            "url": url,
                            "title": "",
                            "isActive": true,
                            "isLoading": false,
                            "loadProgress": 1.0,
                            "isPinned": false,
                            "isHidden": false,
                            "windowId": window_id,
                            "index": 1,
                            "browserContextId": win.legacy_dir,
                            "liveBrowserContextId": win.live_ctx,
                        }
                    }))
                }
                "Target.attachToTarget" => {
                    let target_id = params["targetId"].as_str().unwrap_or_default();
                    let sid = format!("cdp-sess-{}", s.next_session_id);
                    s.next_session_id += 1;
                    let tab_id = s
                        .tabs
                        .iter()
                        .find(|t| t.target_id == target_id)
                        .map(|t| t.tab_id);
                    if let Some(tab_id) = tab_id {
                        s.sessions.insert(sid.clone(), tab_id);
                    }
                    Ok(json!({ "sessionId": sid }))
                }
                "Page.navigate" => {
                    let url = params["url"].as_str().unwrap_or_default().to_string();
                    if let Some(sid) = session.as_ref()
                        && let Some(&tab_id) = s.sessions.get(sid.as_str())
                        && let Some(tab) = s.tabs.iter_mut().find(|t| t.tab_id == tab_id)
                    {
                        tab.url = url;
                    }
                    Ok(json!({ "frameId": "main" }))
                }
                "Target.detachFromTarget" | "Target.setDiscoverTargets" => Ok(json!({})),
                "Target.getTargets" => {
                    let infos: Vec<Value> = s
                        .tabs
                        .iter()
                        .map(|t| {
                            let mut info = json!({
                                "targetId": t.target_id,
                                "type": "page",
                                "tabId": t.tab_id,
                                "url": t.url,
                                "title": "Tab",
                                "attached": false,
                            });
                            if let Some(ref opener) = t.opener_target_id {
                                info["openerId"] = json!(opener);
                            }
                            info
                        })
                        .collect();
                    Ok(json!({ "targetInfos": infos }))
                }
                "Browser.activateTab" => {
                    if let Some(tab_id) = params["tabId"].as_i64() {
                        s.activated_tabs.push(tab_id);
                    }
                    Ok(json!({}))
                }
                "Browser.closeTab" => {
                    if let Some(tab_id) = params["tabId"].as_i64() {
                        s.closed_tabs.push(tab_id);
                        s.tabs.retain(|t| t.tab_id != tab_id);
                    }
                    Ok(json!({}))
                }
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
        session: Option<&'a CdpSessionId>,
    ) -> BoxFuture<'a, Result<String, CdpError>> {
        let method = method.to_string();
        let params_json = params_json.to_string();
        let session = session.cloned();
        Box::pin(async move {
            let params: Value = serde_json::from_str(&params_json).unwrap_or(json!({}));
            Ok(self
                .send_at_epoch(expected_epoch, &method, params, session.as_ref())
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
async fn real_engine_tabs_enforces_cockpit_place_live_profile_finish_and_popup_close()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Database::open(dir.path().join("browserclaw.sqlite")).await?;
    let audit_log = Arc::new(claw_server::db::AuditLog::new(db.clone()));
    let session_tabs = Arc::new(claw_server::db::SessionTabLedger::new(db));
    let sessions = claw_server::services::sessions::Sessions::new(
        audit_log,
        session_tabs.clone(),
        Duration::from_secs(60),
        Duration::from_secs(60),
        Duration::from_secs(60),
        Duration::from_secs(60),
    );
    let tab_registry = TabRegistry::new(session_tabs, sessions.ownership());
    let browser = BrowserService::new(
        0,
        sessions.ownership(),
        tab_registry.clone(),
        NativeCapabilities::default(),
    );

    // Two profiles: work (windows 10 and 12) and personal (window 20, active last!).
    // Legacy `browserContextId` is a directory name ("Profile 2"), while `liveBrowserContextId`
    // is the live UUID ("live-ctx-work-uuid").
    let cdp = ScriptedCdpBrowser::new(
        vec![
            ScriptedWindow {
                window_id: 10,
                window_type: "normal".to_string(),
                is_active: false,
                legacy_dir: "Profile 2".to_string(),
                live_ctx: "live-ctx-work-uuid".to_string(),
            },
            ScriptedWindow {
                window_id: 12,
                window_type: "normal".to_string(),
                is_active: false,
                legacy_dir: "Profile 2".to_string(),
                live_ctx: "live-ctx-work-uuid".to_string(),
            },
            ScriptedWindow {
                window_id: 20,
                window_type: "normal".to_string(),
                is_active: true,
                legacy_dir: "Default".to_string(),
                live_ctx: "live-ctx-personal-uuid".to_string(),
            },
        ],
        vec![
            ScriptedTab {
                tab_id: 101,
                target_id: "t-101".to_string(),
                window_id: 10,
                url: "https://example.test/not-cockpit".to_string(),
                legacy_dir: "Profile 2".to_string(),
                live_ctx: "live-ctx-work-uuid".to_string(),
                opener_target_id: None,
            },
            ScriptedTab {
                tab_id: 102,
                target_id: "t-102".to_string(),
                window_id: 10,
                url: "chrome-extension://pjimfkbpehlcllblajnpfamdfjhhlgkc/newtab.html#/connectors"
                    .to_string(),
                legacy_dir: "Profile 2".to_string(),
                live_ctx: "live-ctx-work-uuid".to_string(),
                opener_target_id: None,
            },
        ],
    );
    let session = BrowserSession::new(cdp.clone(), BrowserSessionHooks::default());
    tab_registry.observe_session(session.clone(), 1).await?;
    browser.set_session_for_testing(session).await;

    let engine_tabs = EngineTabs::new(
        browser,
        tab_registry.clone(),
        NeoEngine::disabled("unit test"),
    );

    // 1. Non-cockpit tab gives NO place.
    assert!(engine_tabs.place(TabId(101)).await.is_none());
    // Unknown tab gives NO place.
    assert!(engine_tabs.place(TabId(999)).await.is_none());

    // 2. Cockpit tab gives Place with the LIVE profile id (NOT legacy "Profile 2").
    let place = engine_tabs
        .place(TabId(102))
        .await
        .ok_or_else(|| anyhow::anyhow!("expected cockpit place"))?;
    assert_eq!(place.tab, TabId(102));
    assert_eq!(place.window_id, 10);
    assert_eq!(place.live_profile_id.as_deref(), Some("live-ctx-work-uuid"));

    // 3. `open_consent` opens in window 10 with `browserContextId: live-ctx-work-uuid`,
    //    reserved in `tab_registry`, and navigates to consent URL!
    let consent_url = Url::parse("https://connect.composio.dev/link/abc")?;
    let consent_tab = engine_tabs.open_consent(&consent_url, &place).await?;
    assert!(engine_tabs.is_open(consent_tab).await);
    assert!(tab_registry.is_host_reserved(consent_tab.0).await);

    let create_calls = cdp.calls("Browser.createTab");
    assert_eq!(create_calls.len(), 1);
    assert_eq!(create_calls[0]["windowId"], json!(10));
    assert_eq!(
        create_calls[0]["browserContextId"],
        json!("live-ctx-work-uuid")
    );
    assert_eq!(create_calls[0]["url"], json!("about:blank"));
    // Navigated after reservation!
    let nav_calls = cdp.calls("Page.navigate");
    assert_eq!(nav_calls.len(), 1);
    assert_eq!(nav_calls[0]["url"], json!(consent_url.as_str()));

    // 4. `close` closes the consent tab AND its pop-ups (including nested popup-of-popup)!
    cdp.open_popup(
        consent_tab.0,
        601,
        "https://accounts.google.com/o/oauth2/auth",
    );
    cdp.open_popup(601, 602, "https://accounts.google.com/challenge/mfa");
    tokio::time::sleep(Duration::from_millis(20)).await;
    engine_tabs.close(consent_tab).await;
    assert!(!cdp.has_tab(consent_tab.0));
    assert!(!cdp.has_tab(601), "direct popup must be closed");
    assert!(!cdp.has_tab(602), "nested popup must be closed");
    assert!(!engine_tabs.is_open(consent_tab).await);

    // 5. `finish` when starting Connectors tab is still open: closes consent + activates tab 102.
    let consent2 = engine_tabs.open_consent(&consent_url, &place).await?;
    engine_tabs.finish(consent2, &place).await;
    assert!(!cdp.has_tab(consent2.0));
    assert_eq!(cdp.lock().activated_tabs.last().copied(), Some(102));

    // 6. `finish` when starting Connectors tab has gone: opens Connectors page in window 10,
    //    closes consent tab, and activates the new Connectors tab!
    let consent3 = engine_tabs.open_consent(&consent_url, &place).await?;
    cdp.remove_tab(102);
    engine_tabs.finish(consent3, &place).await;
    assert!(!cdp.has_tab(consent3.0));
    let connectors_tab = cdp
        .tabs()
        .into_iter()
        .find(|t| t.url == claw_server::services::connectors::CONNECTORS_PAGE_URL)
        .ok_or_else(|| anyhow::anyhow!("Connectors page must be opened when original tab gone"))?;
    assert_eq!(connectors_tab.window_id, 10);
    assert_eq!(
        cdp.lock().activated_tabs.last().copied(),
        Some(connectors_tab.tab_id)
    );

    // 7. When starting window 10 is gone, falls back to the most recent normal window of the
    //    SAME profile (window 12), NEVER the active window of another profile (window 20)!
    cdp.remove_window(10);
    let consent4 = engine_tabs.open_consent(&consent_url, &place).await?;
    let last_create = cdp
        .calls("Browser.createTab")
        .last()
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("missing Browser.createTab call"))?;
    assert_eq!(last_create["windowId"], json!(12));
    assert_eq!(last_create["browserContextId"], json!("live-ctx-work-uuid"));
    engine_tabs.close(consent4).await;

    // 8. When NO normal window remains in the work profile (only personal window 20 remains):
    //    returns `TabError::NoWindow` and NEVER calls `Browser.createTab` or `Browser.createWindow`!
    cdp.remove_window(12);
    let creates_before = cdp.calls("Browser.createTab").len();
    let err = engine_tabs.open_consent(&consent_url, &place).await;
    assert_eq!(
        err,
        Err(claw_server::services::connectors::TabError::NoWindow)
    );
    assert_eq!(cdp.calls("Browser.createTab").len(), creates_before);
    assert!(cdp.calls("Browser.createWindow").is_empty());

    // 9. Every single `Browser.createTab` call across the entire test carried BOTH `windowId`
    //    and `browserContextId` (never neither!).
    for params in cdp.calls("Browser.createTab") {
        assert!(params.get("windowId").and_then(Value::as_i64).is_some());
        assert!(
            params
                .get("browserContextId")
                .and_then(Value::as_str)
                .is_some_and(|s| s == "live-ctx-work-uuid")
        );
    }
    Ok(())
}

#[tokio::test]
async fn real_engine_tabs_with_live_embedded_engine_reserves_consent_tab_from_scripts()
-> anyhow::Result<()> {
    let world = desktop::World::new(
        vec![desktop::profile("default", "Default", "Default", true)],
        vec![desktop::normal_window(10, "default", Some("Default"), true)],
        vec![
            desktop::tab(
                101,
                10,
                Some("default"),
                Some("Default"),
                "https://site.synthetic.test/",
            ),
            desktop::tab(
                102,
                10,
                Some("default"),
                Some("Default"),
                "chrome://newtab/",
            ),
        ],
    );
    let harness = desktop::DesktopHarness::start(world, false).await?;

    let engine_tabs = EngineTabs::new(
        harness.state.browser.clone(),
        harness.state.tab_registry.clone(),
        harness.state.neo.clone(),
    );
    let place = engine_tabs
        .place(TabId(102))
        .await
        .ok_or_else(|| anyhow::anyhow!("expected cockpit place for chrome://newtab/"))?;
    assert_eq!(place.window_id, 10);
    assert_eq!(place.live_profile_id.as_deref(), Some("ctx-default"));

    let consent_url = Url::parse("https://connect.composio.dev/link/live-embedded")?;
    let consent_tab = engine_tabs.open_consent(&consent_url, &place).await?;
    assert!(
        harness.state.neo.is_host_reserved(consent_tab),
        "consent tab opened by EngineTabs must be host-reserved in the live EmbeddedEngine"
    );
    assert!(
        harness
            .state
            .tab_registry
            .is_host_reserved(consent_tab.0)
            .await,
        "consent tab must also be host-reserved in TabRegistry"
    );

    // An agent script cannot see the consent tab!
    let session = harness.connect("consent-hidden").await?;
    let pages = harness
        .run(&session, "return context.pages().map(p => p.tabId);")
        .await?;
    let ids = desktop::DesktopHarness::run_json(&pages);
    assert!(
        !ids.as_array()
            .into_iter()
            .flatten()
            .any(|v| v.as_i64() == Some(consent_tab.0)),
        "script must not see EngineTabs consent tab: {ids}"
    );

    engine_tabs.close(consent_tab).await;
    harness.shutdown().await;
    Ok(())
}

// =========================================================================
// 20. `confirm(Continue)` link failure keeps the `Asked` clock alive & ticks events
// =========================================================================

#[tokio::test]
async fn confirm_continue_link_failure_preserves_asked_timer_and_announces_fallback()
-> anyhow::Result<()> {
    let waits = Waits {
        asked_timeout: Duration::from_millis(120),
        authorizing_timeout: Duration::from_secs(10),
        authorize_poll_interval: Duration::from_millis(15),
        ..fast_waits()
    };
    let h = Harness::with_options(RULES, waits, FakePersonTabs::new(), true).await?;

    // Case 1: link fails from `Asked` — the bumped sequence must not orphan the `Asked` timer.
    let waiting = h
        .connectors
        .connect(
            ConnectAsk::ByAgent {
                connector: "gmail".to_string(),
                label: "work".to_string(),
                reason: Some("Read receipts".to_string()),
                asked_by: Some("Claude Code".to_string()),
                session: SessionId::new("sess-link-fail-asked"),
            },
            Duration::ZERO,
        )
        .await?;
    let ConnectState::Waiting(req) = waiting else {
        panic!("expected Waiting, got {waiting:?}");
    };
    let req_id = RequestId::new(req.id);

    h.synthetic.set_unreachable(true);
    let err = h
        .connectors
        .confirm(
            &req_id,
            Confirm::Continue {
                access: Access::Read,
                from: Some(FakePersonTabs::DEFAULT_COCKPIT_TAB),
            },
        )
        .await;
    assert!(
        matches!(
            err,
            Err(ConnectorError::Refused {
                kind: Refusal::ProviderUnreachable,
                ..
            })
        ),
        "expected ProviderUnreachable on failed link, got {err:?}"
    );
    h.synthetic.set_unreachable(false);

    // Without touching the request again, the re-armed `Asked` timer must expire it cleanly.
    let mut events = h.connectors.subscribe_requests();
    tokio::time::timeout(Duration::from_secs(2), events.changed()).await??;
    let ov = h.connectors.overview(None).await?;
    assert!(ov.request.is_none());
    assert_eq!(
        ov.ended.as_ref().map(|e| e.status),
        Some(ConnectorEndedRequestStatus::TimedOut)
    );
    h.connectors.cancel(&req_id).await?;

    // Case 2: "Open sign-in again" from `Authorizing` hits link failure — falls back to `Asked`,
    // announces the phase change immediately, and re-arms a fresh `Asked` timer.
    h.synthetic.push_link_outcome(SyntheticLinkOutcome::Abandon);
    let _ = h
        .connectors
        .connect(
            ConnectAsk::ByPerson {
                connector: "gmail".to_string(),
                label: "personal".to_string(),
                access: Access::ReadAndChange,
                from: Some(FakePersonTabs::DEFAULT_COCKPIT_TAB),
            },
            Duration::ZERO,
        )
        .await?;
    let ov_auth = h.connectors.overview(None).await?;
    let auth_req = ov_auth
        .request
        .ok_or_else(|| anyhow::anyhow!("expected authorizing request"))?;
    assert_eq!(auth_req.status, ConnectorRequestStatus::Authorizing);
    let auth_req_id = RequestId::new(auth_req.id);

    let mut events2 = h.connectors.subscribe_requests();
    let version_before = *events2.borrow_and_update();
    h.synthetic.set_unreachable(true);
    let err2 = h
        .connectors
        .confirm(
            &auth_req_id,
            Confirm::Continue {
                access: Access::ReadAndChange,
                from: Some(FakePersonTabs::DEFAULT_COCKPIT_TAB),
            },
        )
        .await;
    assert!(matches!(
        err2,
        Err(ConnectorError::Refused {
            kind: Refusal::ProviderUnreachable,
            ..
        })
    ));
    h.synthetic.set_unreachable(false);

    let version_after = *events2.borrow_and_update();
    assert!(
        version_after > version_before,
        "falling back from Authorizing to Asked on link failure must tick request events"
    );
    let ov_asked = h.connectors.overview(None).await?;
    assert_eq!(
        ov_asked.request.as_ref().map(|r| r.status),
        Some(ConnectorRequestStatus::Asked)
    );

    // And the fresh `Asked` timer expires it without any further calls.
    tokio::time::timeout(Duration::from_secs(2), events2.changed()).await??;
    let ov_done = h.connectors.overview(None).await?;
    assert!(ov_done.request.is_none());
    assert_eq!(
        ov_done.ended.as_ref().map(|e| e.status),
        Some(ConnectorEndedRequestStatus::TimedOut)
    );
    Ok(())
}
