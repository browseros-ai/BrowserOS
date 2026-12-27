//! A group operation can also change the groups that its Pages leave. Resolve
//! those and the destination from native inventory, never from script data.

use std::collections::{BTreeMap, BTreeSet};

use browseros_cdp::browser::{GetTabGroupsResult, GetTabsResult, GetWindowsResult, TabInfo};
use browseros_core::{BrowserView, CoreError, TabId, normal_windows};
use neo_server::hosted::HostError;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::sync::OwnedMutexGuard;

use crate::{
    ids::ConvoId,
    services::{neo::methods::BrowserAction, sessions::PageOwnership},
};

/// Include placement and target identity in the comparison. The same IDs
/// can move between groups, or point at a replaced target, while we wait.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Membership(BTreeMap<TabId, Placement>);

#[derive(Debug, PartialEq, Eq)]
struct Placement {
    target: String,
    window: i64,
    group: Option<String>,
    profile: Option<String>,
    context: Option<String>,
    directory: Option<String>,
}

fn incomplete() -> HostError {
    HostError::unavailable(
        "Could not verify every affected tab. Refresh the list and retry.".into(),
    )
}

async fn inventory<T: DeserializeOwned>(
    view: &BrowserView,
    name: &str,
    method: &'static str,
) -> Result<T, HostError> {
    let value = view
        .cdp(method, json!({}), None)
        .await
        .map_err(|error| match error {
            CoreError::Target(_)
            | CoreError::FeatureWithheld { .. }
            | CoreError::NativeFeatureUnavailable { .. } => super::answer_error(name, error),
            _ => incomplete(),
        })?;
    serde_json::from_value(value).map_err(|_| incomplete())
}

// A popup cannot keep the last normal window alive. Count only actual tabs,
// and check the two native inventories agree before trusting any survivor.
fn check_survivor(
    view: &BrowserView,
    tabs: &GetTabsResult,
    windows: &GetWindowsResult,
    closing: impl Fn(&TabInfo) -> bool,
) -> Result<(), HostError> {
    let normal = normal_windows(view, tabs, windows).ok_or_else(incomplete)?;
    let survives = tabs.tabs.iter().any(|tab| {
        !closing(tab) && !tab.is_hidden && tab.window_id.is_some_and(|id| normal.contains(&id))
    });
    if !survives {
        return Err(HostError::unavailable(
            "Cannot close the last normal browser window.".into(),
        ));
    }
    Ok(())
}

impl Membership {
    /// Finish any automatic placement before discovering the tabs to reserve.
    /// The caller holds the lock through dispatch and still revalidates the
    /// snapshot because other clients and the user can move tabs independently.
    pub(super) async fn begin(
        ownership: &PageOwnership,
        convo: &ConvoId,
        view: &BrowserView,
        name: &str,
        action: BrowserAction,
        params: &Value,
        direct: &[TabId],
    ) -> Result<(Self, Option<OwnedMutexGuard<()>>), HostError> {
        let guard = if action.changes_group() {
            Some(
                ownership
                    .group_operation_lock(convo)
                    .await
                    .lock_owned()
                    .await,
            )
        } else {
            None
        };
        let members = Self::read(view, name, action, params, direct).await?;
        Ok((members, guard))
    }

    async fn read(
        view: &BrowserView,
        name: &str,
        action: BrowserAction,
        params: &Value,
        direct: &[TabId],
    ) -> Result<Self, HostError> {
        if action.changes_group() {
            let groups = inventory(view, name, "Browser.getTabGroups").await?;
            // Profile-scoped views verify global normal-window survivors privately under the close
            // reservation so foreign-profile or out-of-pin survivors are honored without leaking
            // metadata; unbound views keep the inline check here.
            let windows =
                if matches!(action, BrowserAction::CloseTabGroup) && view.binding().is_none() {
                    Some(inventory(view, name, "Browser.getWindows").await?)
                } else {
                    None
                };
            let tabs: GetTabsResult = inventory(view, name, "Browser.getTabs").await?;
            let destination = params["groupId"].as_str();
            if let Some(windows) = windows {
                let id = destination.ok_or_else(incomplete)?;
                check_survivor(view, &tabs, &windows, |tab| {
                    tab.group_id.as_deref() == Some(id)
                })?;
            }
            Self::groups(tabs, groups, direct, destination)
        } else if matches!(
            action,
            BrowserAction::CloseWindow | BrowserAction::OpenTabInWindow
        ) {
            let id = params["windowId"].as_i64().ok_or_else(incomplete)?;
            let windows = inventory(view, name, "Browser.getWindows").await?;
            let tabs = inventory(view, name, "Browser.getTabs").await?;
            if matches!(action, BrowserAction::CloseWindow) && view.binding().is_none() {
                check_survivor(view, &tabs, &windows, |tab| tab.window_id == Some(id))?;
            }
            Self::window(tabs, windows, id)
        } else {
            // The SDK already resolves and rechecks direct Page arguments.
            Ok(Self::default())
        }
    }

    pub(super) async fn revalidate(
        &self,
        view: &BrowserView,
        name: &str,
        action: BrowserAction,
        params: &Value,
        direct: &[TabId],
    ) -> Result<(), HostError> {
        if *self != Self::read(view, name, action, params, direct).await? {
            return Err(HostError::unavailable(
                "Tab membership changed. Refresh the list and retry.".into(),
            ));
        }
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn tabs(&self) -> Vec<TabId> {
        self.0.keys().copied().collect()
    }

    /// Tabs to hand to `HostOperation::reserve`, keeping `Membership`'s full window/group
    /// snapshot intact for consistency checks while excluding tabs selected by `include`.
    pub(super) fn reserve_tabs(&self, mut include: impl FnMut(TabId) -> bool) -> Vec<TabId> {
        self.0.keys().copied().filter(|&tab| include(tab)).collect()
    }

    fn collect(tabs: impl Iterator<Item = TabInfo>) -> Result<Self, HostError> {
        let mut members = BTreeMap::new();
        for tab in tabs {
            let placement = Placement {
                target: tab.target_id,
                window: tab.window_id.ok_or_else(incomplete)?,
                group: tab.group_id,
                profile: tab.browser_profile_id,
                context: tab.live_browser_context_id,
                directory: tab.browser_context_id,
            };
            if placement.target.is_empty() || members.insert(TabId(tab.tab_id), placement).is_some()
            {
                return Err(incomplete());
            }
        }
        if members.is_empty() {
            return Err(incomplete());
        }
        Ok(Self(members))
    }

    fn window(tabs: GetTabsResult, windows: GetWindowsResult, id: i64) -> Result<Self, HostError> {
        let mut matches = windows.windows.iter().filter(|w| w.window_id == id);
        let window = matches.next().ok_or_else(incomplete)?;
        let members = Self::collect(tabs.tabs.into_iter().filter(|t| t.window_id == Some(id)))?;
        if matches.next().is_some()
            || usize::try_from(window.tab_count).ok() != Some(members.0.len())
            || window
                .active_tab_id
                .is_some_and(|id| !members.0.contains_key(&TabId(id)))
        {
            return Err(incomplete());
        }
        Ok(members)
    }

    fn groups(
        tabs: GetTabsResult,
        groups: GetTabGroupsResult,
        direct: &[TabId],
        destination: Option<&str>,
    ) -> Result<Self, HostError> {
        let mut affected: BTreeSet<_> = destination.into_iter().collect();
        for tab in &tabs.tabs {
            if direct.contains(&TabId(tab.tab_id))
                && let Some(id) = &tab.group_id
            {
                affected.insert(id.as_str());
            }
        }
        // Cross-check in both directions. A missing groupId on a tab must
        // not let a move skip its old siblings in the group inventory.
        for group in &groups.groups {
            if group.tab_ids.iter().any(|id| direct.contains(&TabId(*id))) {
                affected.insert(&group.group_id);
            }
        }
        let mut expected = BTreeSet::new();
        let mut found = BTreeSet::new();
        for group in &groups.groups {
            if !affected.contains(group.group_id.as_str()) {
                continue;
            }
            if !found.insert(group.group_id.as_str()) || group.tab_ids.is_empty() {
                return Err(incomplete());
            }
            for id in &group.tab_ids {
                if !expected.insert((TabId(*id), group.window_id, group.group_id.as_str())) {
                    return Err(incomplete());
                }
            }
        }
        if found != affected {
            return Err(incomplete());
        }
        let members = Self::collect(tabs.tabs.into_iter().filter(|t| {
            direct.contains(&TabId(t.tab_id))
                || t.group_id.as_deref().is_some_and(|id| found.contains(id))
        }))?;
        if !direct.iter().all(|id| members.0.contains_key(id)) {
            return Err(incomplete());
        }
        for (tab, placement) in &members.0 {
            if let Some(group) = &placement.group
                && !expected.remove(&(*tab, placement.window, group.as_str()))
            {
                return Err(incomplete());
            }
        }
        if !expected.is_empty() {
            return Err(incomplete());
        }
        Ok(members)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{PoisonError, atomic::Ordering};

    use super::*;
    use crate::api::mcp::test_support::{ProfileConnection, current_session};

    fn group(tabs: &[i64]) -> Value {
        json!({"groupId":"G", "windowId":1, "tabIds":tabs, "title":"test",
               "color":"blue", "collapsed":false})
    }

    #[tokio::test]
    async fn legacy_window_close_requires_consistent_unbound_inventory() -> anyhow::Result<()> {
        use browseros_core::{BrowserSession, BrowserSessionHooks, NativeCapabilities};

        let peer = ProfileConnection::new();
        let view = BrowserView::unbound(
            BrowserSession::new_with_native(
                peer.clone(),
                BrowserSessionHooks::default(),
                NativeCapabilities::from_browseros_version(Some("0.51.0")),
            ),
            None,
        );
        let current = BrowserView::unbound(current_session(peer.clone()), None);
        let action = BrowserAction::CloseWindow;
        let window = json!({"windowId":1});
        let read = || Membership::read(&view, "neo.closeWindow", action, &window, &[]);
        let to_legacy = |inventory: &std::sync::Mutex<Vec<Value>>| -> anyhow::Result<()> {
            for item in inventory
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .iter_mut()
            {
                let fields = item.as_object_mut().ok_or_else(incomplete)?;
                let directory = fields.remove("browserProfileId").ok_or_else(incomplete)?;
                fields.insert("browserContextId".into(), directory);
                fields.remove("liveBrowserContextId");
            }
            Ok(())
        };
        to_legacy(&peer.windows)?;
        assert!(read().await.is_err());
        to_legacy(&peer.tabs)?;
        assert!(
            Membership::read(&current, "neo.closeWindow", action, &window, &[])
                .await
                .is_err()
        );
        let members = read().await?;
        assert_eq!(members.tabs(), [TabId(101)]);
        peer.windows.lock().unwrap_or_else(PoisonError::into_inner)[0]["browserContextId"] =
            json!("other");
        assert!(read().await.is_err());
        peer.tabs.lock().unwrap_or_else(PoisonError::into_inner)[0]["browserContextId"] =
            json!("other");
        assert!(
            members
                .revalidate(&view, "neo.closeWindow", action, &window, &[])
                .await
                .is_err()
        );
        peer.tabs.lock().unwrap_or_else(PoisonError::into_inner)[0]["browserProfileId"] =
            json!("partial");
        assert!(read().await.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn bulk_close_requires_a_surviving_normal_window() -> anyhow::Result<()> {
        let peer = ProfileConnection::new();
        let view = BrowserView::unbound(current_session(peer.clone()), None);
        let window = json!({"windowId":1});
        let group_id = json!({"groupId":"G"});
        peer.groups
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(group(&[101]));
        peer.tabs.lock().unwrap_or_else(PoisonError::into_inner)[0]["groupId"] = json!("G");
        let close_window = BrowserAction::CloseWindow;
        let close_group = BrowserAction::CloseTabGroup;
        let windows =
            Membership::read(&view, "neo.closeWindow", close_window, &window, &[]).await?;
        let group =
            Membership::read(&view, "neo.closeTabGroup", close_group, &group_id, &[]).await?;
        for w in &mut peer.windows.lock().unwrap_or_else(PoisonError::into_inner)[1..] {
            w["windowType"] = json!("popup");
        }
        for (members, name, action, params) in [
            (&windows, "neo.closeWindow", close_window, &window),
            (&group, "neo.closeTabGroup", close_group, &group_id),
        ] {
            assert!(
                members
                    .revalidate(&view, name, action, params, &[])
                    .await
                    .is_err_and(|err| err.to_string().contains("last normal browser window"))
            );
        }
        Membership::read(
            &view,
            "neo.openTabInWindow",
            BrowserAction::OpenTabInWindow,
            &window,
            &[],
        )
        .await?;
        Ok(())
    }

    #[tokio::test]
    async fn incomplete_or_disagreeing_inventory_is_not_authority() -> anyhow::Result<()> {
        let peer = ProfileConnection::new();
        let view = BrowserView::unbound(current_session(peer.clone()), None);
        let action = BrowserAction::CloseTabGroup;
        let params = json!({"groupId":"G"});
        let read = || Membership::read(&view, "neo.closeTabGroup", action, &params, &[]);
        assert!(read().await.is_err());
        peer.groups
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(group(&[101]));
        assert!(read().await.is_err());
        peer.tabs.lock().unwrap_or_else(PoisonError::into_inner)[0]["groupId"] = json!("G");
        assert_eq!(read().await?.tabs(), vec![TabId(101)]);
        peer.groups.lock().unwrap_or_else(PoisonError::into_inner)[0] = group(&[101, 104]);
        assert!(read().await.is_err());
        peer.groups
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        assert!(
            Membership::read(
                &view,
                "neo.removeFromTabGroup",
                BrowserAction::RemoveFromTabGroup,
                &json!({}),
                &[TabId(101)]
            )
            .await
            .is_err()
        );

        let params = json!({"windowId":1});
        let window = || {
            Membership::read(
                &view,
                "neo.closeWindow",
                BrowserAction::CloseWindow,
                &params,
                &[],
            )
        };
        assert_eq!(window().await?.tabs(), vec![TabId(101)]);
        peer.windows.lock().unwrap_or_else(PoisonError::into_inner)[0]["tabCount"] = json!(2);
        assert!(window().await.is_err());
        peer.fail_inventory.store(true, Ordering::SeqCst);
        assert!(window().await.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn explicit_grouping_waits_for_automatic_placement_before_reserving() -> anyhow::Result<()>
    {
        for (name, action, params) in [
            (
                "neo.createTabGroup",
                BrowserAction::CreateTabGroup,
                json!({"title":"choice"}),
            ),
            (
                "neo.addToTabGroup",
                BrowserAction::AddToTabGroup,
                json!({"groupId":"G"}),
            ),
        ] {
            let peer = ProfileConnection::new();
            peer.groups
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(group(&[101]));
            {
                let mut tabs = peer.tabs.lock().unwrap_or_else(PoisonError::into_inner);
                tabs[0]["groupId"] = json!("G");
                tabs[2]["windowId"] = json!(1);
            }
            let view = BrowserView::unbound(current_session(peer), None);
            let ownership = PageOwnership::new();
            let convo = ConvoId::new("same-run");
            let lock = ownership.group_operation_lock(&convo).await;
            let placing = lock.lock().await;
            let pages = [TabId(103)];
            let pending =
                Membership::begin(&ownership, &convo, &view, name, action, &params, &pages);
            tokio::pin!(pending);
            assert!(futures_util::poll!(&mut pending).is_pending());

            // The worker has already sent its write when the script requests the move.
            view.cdp(
                "Browser.createTabGroup",
                json!({"title":"automatic","tabIds":[103]}),
                None,
            )
            .await?;
            drop(placing);
            let (members, _guard) = pending.await?;
            members
                .revalidate(&view, name, action, &params, &pages)
                .await?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_destination_changed_while_waiting_invalidates_the_reservation() -> anyhow::Result<()>
    {
        let peer = ProfileConnection::new();
        let view = BrowserView::unbound(current_session(peer.clone()), None);
        let action = BrowserAction::AddToTabGroup;
        let params = json!({"groupId":"G"});
        let pages = [TabId(103)];
        peer.groups
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(group(&[101]));
        peer.tabs.lock().unwrap_or_else(PoisonError::into_inner)[0]["groupId"] = json!("G");
        let members = Membership::read(&view, "neo.addToTabGroup", action, &params, &pages).await?;
        assert_eq!(members.tabs(), vec![TabId(101), TabId(103)]);
        peer.pause_group_lookup.store(true, Ordering::SeqCst);
        let change = async {
            peer.group_lookup_entered.notified().await;
            peer.groups.lock().unwrap_or_else(PoisonError::into_inner)[0] = group(&[101, 102]);
            let mut tabs = peer.tabs.lock().unwrap_or_else(PoisonError::into_inner);
            tabs[1]["windowId"] = json!(1);
            tabs[1]["groupId"] = json!("G");
            peer.group_lookup_release.notify_one();
        };
        let (result, ()) = tokio::join!(
            members.revalidate(&view, "neo.addToTabGroup", action, &params, &pages),
            change
        );
        assert!(result.is_err_and(|error| error.to_string().contains("membership changed")));
        Ok(())
    }
}
