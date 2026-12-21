//! Reliable cleanup of finished-agent browser tabs.
//!
//! Releasing a session's tab ownership stamps the ledger but never closes the
//! Chrome tab. This reconciliation sweep closes any tab that was agent-owned but
//! now has no live owner, once the retention window has elapsed, sparing the tab the
//! user is currently viewing. It is idempotent and only acts on tabs the browser
//! still reports open, so it survives crashes, disconnects, ungrouped tabs, and
//! popup children.

use crate::{db::SessionTabLedger, error::AppResult, services::browser::BrowserService};
use browseros_cdp::{CdpError, browser::GetTabsResult};
use browseros_core::{CloseLease, CoreError, ProtocolSession, pages::PageInfo};
use serde_json::json;
use std::{collections::HashMap, time::Duration};
use tracing::warn;

/// One tab the browser currently reports open.
struct LiveTab {
    tab_id: i64,
    is_active: bool,
}

/// The tabs to close this pass: orphaned owned tabs that are still open and not
/// the foreground tab. An active tab is spared and closed on a later pass once
/// the user moves off it; an orphaned tab the browser no longer lists is already
/// gone and needs nothing.
fn tabs_to_close(orphaned: &[i64], live: &[LiveTab]) -> Vec<i64> {
    let live_active: HashMap<i64, bool> =
        live.iter().map(|tab| (tab.tab_id, tab.is_active)).collect();
    orphaned
        .iter()
        .copied()
        .filter(|tab_id| matches!(live_active.get(tab_id), Some(false)))
        .collect()
}

/// Closes finished-agent tabs whose grace has elapsed, returning how many closed.
/// Browser errors (unreachable or a failed listing) abort the pass harmlessly;
/// the next tick retries once the browser is reachable again.
pub async fn sweep_orphaned_tabs(
    session_tabs: &SessionTabLedger,
    browser: &BrowserService,
    now: i64,
    cleanup_grace: Duration,
    desktop_port: Option<u16>,
) -> AppResult<usize> {
    let cutoff = now.saturating_sub(i64::try_from(cleanup_grace.as_millis()).unwrap_or(i64::MAX));
    let orphaned = session_tabs.list_orphaned_owned_tabs(cutoff).await?;
    if orphaned.is_empty() {
        return Ok(0);
    }
    let Some(session) = browser.session().await else {
        return Ok(0);
    };
    let root = ProtocolSession::root(session.connection()).at_connection_epoch();
    let pages = match session.pages.list().await {
        Ok(pages) => pages,
        Err(error) => {
            warn!(error = %error, "agent tab cleanup could not list tabs");
            return Ok(0);
        }
    };
    let live: Vec<LiveTab> = pages
        .iter()
        .map(|page| LiveTab {
            tab_id: page.tab_id.0,
            is_active: page.is_active,
        })
        .collect();
    let page_by_tab: HashMap<i64, &PageInfo> =
        pages.iter().map(|page| (page.tab_id.0, page)).collect();

    // Desktop cleanup also rechecks each candidate under the browser close lease.
    let foreground = session
        .pages
        .get_active()
        .await
        .ok()
        .flatten()
        .map(|page| page.tab_id.0);

    let mut closed = 0;
    for tab_id in tabs_to_close(&orphaned, &live) {
        let Some(&page) = page_by_tab.get(&tab_id) else {
            continue;
        };
        if Some(tab_id) == foreground {
            continue;
        }
        let lease = if let Some(port) = desktop_port {
            let Ok(lease) = CloseLease::reserve(session.clone(), port, vec![page.tab_id]) else {
                break;
            };
            let Ok(attached) = session.pages.get_session(page.page_id.clone()).await else {
                continue;
            };
            if attached.target_id != page.target_id {
                continue;
            }
            lease.watch_unload(&attached.session_id);
            let Ok(list) = root
                .send::<_, GetTabsResult>("Browser.getTabs", json!({}))
                .await
            else {
                break;
            };
            if !still_inactive(page, &list) {
                continue;
            }
            Some(lease)
        } else {
            None
        };
        if session_tabs.open_owner_exists(tab_id).await? {
            continue;
        }
        let result = if let Some(lease) = lease {
            if !session.is_connected()
                || root.connection_epoch() != session.connection().connection_epoch()
            {
                break;
            }
            lease.sent();
            let result = root
                .send_value(
                    "Browser.closeTab",
                    json!({"targetId":page.target_id.as_str()}),
                )
                .await;
            if matches!(result, Err(CoreError::Cdp(CdpError::Protocol { .. })))
                || root
                    .send::<_, GetTabsResult>("Browser.getTabs", json!({"includeHidden":true}))
                    .await
                    .is_ok_and(|live| !live.tabs.iter().any(|t| t.tab_id == tab_id))
            {
                lease.settled();
            }
            result.map(|_| ())
        } else {
            session.pages.close(page.page_id.clone()).await
        };
        match result {
            Ok(()) => closed += 1,
            Err(error) => warn!(tab_id, error = %error, "agent tab cleanup close failed"),
        }
    }
    Ok(closed)
}

fn still_inactive(page: &PageInfo, live: &GetTabsResult) -> bool {
    let (Some(window), Some(profile), Some(context)) = (
        page.window_id,
        &page.browser_profile_id,
        &page.live_browser_context_id,
    ) else {
        return false;
    };
    if profile.0.is_empty() || context.0.is_empty() || page.target_id.as_str().is_empty() {
        return false;
    }
    let same_window = |t: &browseros_cdp::browser::TabInfo| {
        t.window_id == Some(window.0)
            && !t.is_hidden
            && t.browser_profile_id.as_ref() == Some(&profile.0)
            && t.live_browser_context_id.as_ref() == Some(&context.0)
    };
    live.tabs.iter().any(|t| {
        same_window(t)
            && !t.is_active
            && t.tab_id == page.tab_id.0
            && t.target_id == page.target_id.as_str()
    }) && live.tabs.iter().any(|t| {
        same_window(t)
            && t.is_active
            && t.tab_id != page.tab_id.0
            && t.target_id != page.target_id.as_str()
            && !t.target_id.is_empty()
    })
}

#[cfg(test)]
mod tests {
    use super::{LiveTab, still_inactive, sweep_orphaned_tabs, tabs_to_close};
    use crate::{
        db::{DATABASE_FILENAME, Database, SessionTabLedger},
        services::browser::{BrowserService, TabRegistry},
    };
    use browseros_core::{
        BrowserSession, BrowserSessionHooks, CloseLease, NativeCapabilities, SessionId, TabId,
        testing::{TestConnection, cdp_error},
    };
    use serde_json::{Value, json};
    use std::{sync::Arc, time::Duration};

    fn tab(id: i64, window: i64, profile: &str, active: bool) -> Value {
        json!({
            "tabId": id, "targetId": format!("T{id}"), "windowId": window,
            "url": "about:blank", "title": "fixture", "isActive": active,
            "isLoading": false, "isHidden": false, "loadProgress": 1.0, "isPinned": false,
            "browserProfileId": profile, "liveBrowserContextId": format!("ctx-{profile}")
        })
    }

    fn browser_session(peer: Arc<TestConnection>) -> Arc<BrowserSession> {
        BrowserSession::new_with_native(
            peer,
            BrowserSessionHooks::default(),
            NativeCapabilities::from_browseros_version(Some("0.51.1.3")),
        )
    }

    #[tokio::test]
    async fn desktop_cleanup_needs_the_original_target_and_an_active_sibling() -> anyhow::Result<()>
    {
        let mut tabs = [
            tab(101, 1, "eng", true),
            tab(102, 2, "ops", true),
            tab(103, 3, "eng", true),
        ];
        let peer = TestConnection::new([("Browser.getTabs", json!({"tabs": tabs}))]);
        tabs[0]["isActive"] = json!(false);
        let session = browser_session(peer);
        let pages = session.pages.list().await?;
        let page = pages
            .iter()
            .find(|p| p.tab_id.0 == 101)
            .ok_or_else(|| anyhow::anyhow!("missing fixture page"))?;
        let allowed = |tabs: &[serde_json::Value]| -> anyhow::Result<bool> {
            Ok(still_inactive(
                page,
                &serde_json::from_value(json!({"tabs":tabs}))?,
            ))
        };
        assert!(!allowed(&tabs)?);
        tabs[2]["windowId"] = json!(1);
        assert!(allowed(&tabs)?);
        tabs[0]["isActive"] = json!(true);
        assert!(!allowed(&tabs)?);
        tabs[0]["isActive"] = json!(false);
        tabs[0]["targetId"] = json!("replaced");
        assert!(!allowed(&tabs)?);
        Ok(())
    }

    #[tokio::test]
    async fn desktop_cleanup_releases_after_a_correlated_veto_or_browser_refusal()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let database = Database::open(dir.path().join(DATABASE_FILENAME)).await?;
        let ledger = Arc::new(SessionTabLedger::new(database));
        let peer = TestConnection::new([]);
        let active = tab(102, 1, "eng", true);
        peer.always(
            "Browser.getTabs",
            json!({"tabs":[tab(101, 1, "eng", false), active]}),
        )?;
        peer.always("Browser.getActiveTab", json!({"tab":active}))?;
        peer.always("Target.attachToTarget", json!({"sessionId":"orphan"}))?;
        for method in ["Page.enable", "DOM.enable", "Browser.closeTab"] {
            peer.always(method, json!({}))?;
        }
        let session = browser_session(peer.clone());
        let ownership = Arc::default();
        let registry = TabRegistry::new(ledger.clone(), Arc::clone(&ownership));
        let browser = BrowserService::new(0, ownership, registry, session.native());
        browser.set_session_for_testing(session.clone()).await;
        ledger.enqueue_claim_tab_for_session(
            101,
            Some("T101".into()),
            "owner".into(),
            "agent".into(),
            1,
        );
        ledger.enqueue_release_tab_for_session(101, "owner".into());
        ledger.drain_writes().await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let sweep = || sweep_orphaned_tabs(&ledger, &browser, i64::MAX, Duration::ZERO, Some(port));
        let reserve = || CloseLease::reserve(session.clone(), port, vec![TabId(102)]);
        let veto = |id: &str| {
            peer.emit(
                "Page.javascriptDialogOpening",
                json!({"type":"beforeunload"}),
                Some(SessionId::from(id.to_string())),
            );
            peer.emit(
                "Page.javascriptDialogClosed",
                json!({"result":false}),
                Some(SessionId::from(id.to_string())),
            );
        };
        sweep().await?;
        assert!(reserve().is_err());
        veto("unrelated");
        tokio::task::yield_now().await;
        assert!(reserve().is_err());
        veto("orphan");
        tokio::time::timeout(Duration::from_secs(2), async {
            while reserve().is_err() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
        peer.always("Browser.closeTab", cdp_error("refused"))?;
        assert_eq!(sweep().await?, 0);
        assert!(reserve().is_ok());
        let closes = peer
            .calls()?
            .into_iter()
            .filter(|c| c.method == "Browser.closeTab")
            .collect::<Vec<_>>();
        assert_eq!(closes.len(), 2);
        assert!(
            closes
                .iter()
                .all(|c| c.params == json!({"targetId":"T101"}))
        );
        Ok(())
    }

    fn live(tab_id: i64, is_active: bool) -> LiveTab {
        LiveTab { tab_id, is_active }
    }

    #[test]
    fn closes_orphaned_live_inactive_tabs_only() {
        let orphaned = [11, 12, 13, 99];
        let live = [live(11, false), live(12, true), live(13, false)];
        assert_eq!(tabs_to_close(&orphaned, &live), vec![11, 13]);
    }

    #[test]
    fn spares_the_foreground_tab() {
        assert!(tabs_to_close(&[42], &[live(42, true)]).is_empty());
    }

    #[test]
    fn skips_tabs_the_browser_no_longer_lists() {
        assert!(tabs_to_close(&[7], &[live(8, false)]).is_empty());
    }
}
