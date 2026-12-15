use crate::ids::ConvoId;
use browseros_core::{BrowserProfileId, PageId, WindowId};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fmt,
    sync::{Arc, Weak},
};
use tokio::sync::{Mutex, RwLock};

pub(crate) type GroupOperationLock = Mutex<()>;

/// Chrome tab-group colour names stored with retained conversation state.
#[derive(Debug, Clone, Copy, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TabGroupColor {
    Grey,
    Blue,
    Red,
    Yellow,
    Green,
    Pink,
    Purple,
    Cyan,
    Orange,
}

impl TabGroupColor {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Grey => "grey",
            Self::Blue => "blue",
            Self::Red => "red",
            Self::Yellow => "yellow",
            Self::Green => "green",
            Self::Pink => "pink",
            Self::Purple => "purple",
            Self::Cyan => "cyan",
            Self::Orange => "orange",
        }
    }
}

impl fmt::Display for TabGroupColor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Conversation-keyed BrowserOS page ownership and browser tab-group state.
/// Both ownership indexes share this lock so page reassignment cannot expose
/// mismatched views.
#[derive(Debug, Default)]
pub struct PageOwnership {
    inner: RwLock<Inner>,
    group_operation_locks: Mutex<HashMap<ConvoId, Weak<GroupOperationLock>>>,
}

#[derive(Debug, Default)]
struct Inner {
    page_owners: HashMap<PageId, ConvoId>,
    convos: HashMap<ConvoId, ConvoTabs>,
}

#[derive(Debug, Default)]
struct ConvoTabs {
    pages: BTreeSet<PageId>,
    group: Option<TabGroup>,
    /// Stable placement for each captured profile/window, independent of rebind revision.
    scoped_groups: HashMap<ScopedGroupKey, String>,
    /// Keep every native group independently of placement pointers. Explicitly
    /// borrowing another group in the same window must not orphan an earlier owned one.
    retained_groups: BTreeMap<String, TabGroup>,
}

/// Native group identity within a conversation: saved profile and actual window.
/// Selection revision stays in BrowserView and the detached creation capability;
/// it must not split a retained group or redirect work to the task's current binding.
/// Unbound captures have no saved profile but still retain their actual window.
#[derive(Debug, Clone, Eq, PartialEq, Hash)]
pub(crate) struct ScopedGroupKey {
    pub browser_profile_id: Option<BrowserProfileId>,
    pub window_id: WindowId,
}

/// One native group's lifecycle state. The current group is only a presentation
/// pointer; archived captured groups remain owned until their individual cleanup finishes.
#[derive(Debug, Clone, Default, Eq, PartialEq)]
pub struct TabGroup {
    pub group_ref: Option<String>,
    pub color: Option<TabGroupColor>,
    pub collapsed: bool,
    pub title: TitleSync,
    pub window_id: Option<WindowId>,
    /// Borrowed groups are never closed by retained-task cleanup.
    pub borrowed: bool,
    pub(crate) scope: Option<ScopedGroupKey>,
}

/// Desired browser group-title state. `Pending` survives disconnects until the
/// matching group and title are confirmed, so stale work cannot acknowledge a newer rename.
#[derive(Debug, Clone, Default, Eq, PartialEq)]
pub enum TitleSync {
    #[default]
    None,
    Synced(String),
    Pending(String),
}

impl TitleSync {
    fn desired_title(&self) -> Option<&str> {
        match self {
            Self::None => None,
            Self::Synced(title) | Self::Pending(title) => Some(title),
        }
    }

    fn mark_synced(&mut self) {
        if let Self::Pending(title) = self {
            *self = Self::Synced(std::mem::take(title));
        }
    }
}

impl TabGroup {
    fn is_empty(&self) -> bool {
        self.group_ref.is_none()
            && self.color.is_none()
            && !self.collapsed
            && self.title == TitleSync::None
    }
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct TabGroupState {
    pub group_ref: Option<String>,
    pub color: Option<TabGroupColor>,
    pub collapsed: bool,
    pub desired_title: Option<String>,
    pub title_sync_pending: bool,
}

impl PageOwnership {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Serializes creation and lifecycle work across every captured group of a conversation.
    pub(crate) async fn group_operation_lock(&self, convo_id: &ConvoId) -> Arc<GroupOperationLock> {
        let mut locks = self.group_operation_locks.lock().await;
        locks.retain(|_, lock| lock.strong_count() > 0);
        if let Some(lock) = locks.get(convo_id).and_then(Weak::upgrade) {
            return lock;
        }
        let lock = Arc::new(Mutex::new(()));
        locks.insert(convo_id.clone(), Arc::downgrade(&lock));
        lock
    }

    pub async fn owner_of_page(&self, page_id: &PageId) -> Option<ConvoId> {
        self.inner.read().await.page_owners.get(page_id).cloned()
    }

    pub async fn claim_page(&self, convo_id: ConvoId, page_id: PageId) {
        let mut inner = self.inner.write().await;
        if let Some(previous) = inner.page_owners.insert(page_id.clone(), convo_id.clone())
            && previous != convo_id
            && let Some(previous_convo) = inner.convos.get_mut(&previous)
        {
            previous_convo.pages.remove(&page_id);
        }
        inner
            .convos
            .entry(convo_id)
            .or_default()
            .pages
            .insert(page_id);
        inner.remove_empty_convos();
    }

    /// Claims `page_id` for `convo_id` unless a conversation already owns it.
    pub async fn claim_page_if_unowned(&self, convo_id: ConvoId, page_id: PageId) {
        let mut inner = self.inner.write().await;
        if inner.page_owners.contains_key(&page_id) {
            return;
        }
        inner.page_owners.insert(page_id.clone(), convo_id.clone());
        inner
            .convos
            .entry(convo_id)
            .or_default()
            .pages
            .insert(page_id);
    }

    pub async fn remove_page(&self, page_id: &PageId) -> Option<ConvoId> {
        let mut inner = self.inner.write().await;
        let owner = inner.page_owners.remove(page_id)?;
        if let Some(convo) = inner.convos.get_mut(&owner) {
            convo.pages.remove(page_id);
        }
        inner.remove_empty_convos();
        Some(owner)
    }

    pub async fn prune_missing_pages(&self, live_pages: &BTreeSet<PageId>) -> Vec<PageId> {
        let mut inner = self.inner.write().await;
        let stale = inner
            .page_owners
            .keys()
            .filter(|page_id| !live_pages.contains(*page_id))
            .cloned()
            .collect::<Vec<_>>();
        for page_id in &stale {
            if let Some(owner) = inner.page_owners.remove(page_id)
                && let Some(convo) = inner.convos.get_mut(&owner)
            {
                convo.pages.remove(page_id);
            }
        }
        inner.remove_empty_convos();
        stale
    }

    pub async fn owned_pages(&self, convo_id: &ConvoId) -> BTreeSet<PageId> {
        self.inner
            .read()
            .await
            .convos
            .get(convo_id)
            .map(|convo| convo.pages.clone())
            .unwrap_or_default()
    }

    pub async fn group(&self, convo_id: &ConvoId) -> Option<TabGroup> {
        self.inner
            .read()
            .await
            .convos
            .get(convo_id)
            .and_then(|convo| convo.group.clone())
    }

    pub async fn update_group(&self, convo_id: &ConvoId, update: impl FnOnce(&mut TabGroup)) {
        let mut inner = self.inner.write().await;
        let convo = inner.convos.entry(convo_id.clone()).or_default();
        update(convo.group.get_or_insert_default());
        if let Some(group) = &convo.group
            && let Some(group_ref) = &group.group_ref
        {
            convo
                .retained_groups
                .insert(group_ref.clone(), group.clone());
            if let Some(scope) = &group.scope {
                convo.scoped_groups.insert(scope.clone(), group_ref.clone());
            } else if let Some(window_id) = group.window_id {
                // An unbound call can complete after later target selection too.
                let key = ScopedGroupKey {
                    browser_profile_id: None,
                    window_id,
                };
                convo.scoped_groups.insert(key, group_ref.clone());
            }
        }
        if convo.group.as_ref().is_some_and(TabGroup::is_empty) {
            convo.group = None;
        }
        inner.remove_empty_convos();
    }

    /// Looks up the profile/window supplied by the admitted view. Revision remains
    /// in BrowserView and delayed creation capabilities; this lookup never reads
    /// or follows the task's current binding. Keep the argument for caller compatibility.
    pub(crate) async fn group_for_capture(
        &self,
        convo_id: &ConvoId,
        profile: &BrowserProfileId,
        window: Option<WindowId>,
        _revision: u64,
    ) -> Option<TabGroup> {
        let scope = ScopedGroupKey {
            browser_profile_id: Some(profile.clone()),
            window_id: window?,
        };
        self.scoped_group(convo_id, &scope).await
    }

    pub(crate) async fn scoped_group(
        &self,
        convo_id: &ConvoId,
        scope: &ScopedGroupKey,
    ) -> Option<TabGroup> {
        let inner = self.inner.read().await;
        let convo = inner.convos.get(convo_id)?;
        convo
            .retained_groups
            .get(convo.scoped_groups.get(scope)?)
            .cloned()
    }

    pub(crate) async fn remember_scoped_group(
        &self,
        convo_id: &ConvoId,
        scope: ScopedGroupKey,
        mut group: TabGroup,
    ) {
        group.window_id = Some(scope.window_id);
        group.scope = Some(scope.clone());
        let mut inner = self.inner.write().await;
        let convo = inner.convos.entry(convo_id.clone()).or_default();
        if let Some(group_ref) = &group.group_ref {
            convo.scoped_groups.insert(scope, group_ref.clone());
            convo
                .retained_groups
                .insert(group_ref.clone(), group.clone());
        }
        convo.group = Some(group);
    }

    /// Lifecycle operations cover every actual group, including those no longer current.
    pub(crate) async fn groups(&self, convo_id: &ConvoId) -> Vec<TabGroup> {
        let inner = self.inner.read().await;
        let Some(convo) = inner.convos.get(convo_id) else {
            return Vec::new();
        };
        convo.retained_groups.values().cloned().collect()
    }

    pub(crate) async fn update_group_by_ref(
        &self,
        convo_id: &ConvoId,
        group_ref: &str,
        mut update: impl FnMut(&mut TabGroup),
    ) {
        let mut inner = self.inner.write().await;
        let Some(convo) = inner.convos.get_mut(convo_id) else {
            return;
        };
        for group in convo
            .retained_groups
            .values_mut()
            .chain(convo.group.iter_mut())
        {
            if group.group_ref.as_deref() == Some(group_ref) {
                update(group);
            }
        }
    }

    pub(crate) async fn forget_group_by_ref(&self, convo_id: &ConvoId, group_ref: &str) {
        let mut inner = self.inner.write().await;
        if let Some(convo) = inner.convos.get_mut(convo_id) {
            convo.scoped_groups.retain(|_, id| id != group_ref);
            convo.retained_groups.remove(group_ref);
            if convo
                .group
                .as_ref()
                .is_some_and(|group| group.group_ref.as_deref() == Some(group_ref))
            {
                convo.group = None;
            }
        }
        inner.remove_empty_convos();
    }

    /// A projected listing can prove a group is no longer this capture's destination,
    /// but cannot prove global absence. Keep lifecycle ownership until global cleanup.
    pub(crate) async fn detach_captured_group(
        &self,
        convo_id: &ConvoId,
        scope: &ScopedGroupKey,
        group_ref: &str,
    ) {
        let mut inner = self.inner.write().await;
        if let Some(convo) = inner.convos.get_mut(convo_id)
            && convo
                .scoped_groups
                .get(scope)
                .is_some_and(|id| id == group_ref)
        {
            convo.scoped_groups.remove(scope);
        }
    }

    pub async fn tab_group_ref(&self, convo_id: &ConvoId) -> Option<String> {
        self.group(convo_id).await.and_then(|group| group.group_ref)
    }

    pub async fn set_tab_group_ref(&self, convo_id: ConvoId, value: Option<String>) {
        self.update_group(&convo_id, |group| {
            group.group_ref = value;
            if group.group_ref.is_none() {
                group.collapsed = false;
                group.title.mark_synced();
            }
        })
        .await;
    }

    /// Clears stale browser state only when it still names the completed operation's group.
    pub async fn clear_tab_group_ref_if_current(
        &self,
        convo_id: &ConvoId,
        group_ref: &str,
    ) -> bool {
        let mut inner = self.inner.write().await;
        let Some(group) = inner
            .convos
            .get_mut(convo_id)
            .and_then(|convo| convo.group.as_mut())
        else {
            return false;
        };
        if group.group_ref.as_deref() != Some(group_ref) {
            return false;
        }
        group.group_ref = None;
        group.collapsed = false;
        group.title.mark_synced();
        let convo = inner
            .convos
            .get_mut(convo_id)
            .unwrap_or_else(|| unreachable!());
        convo.retained_groups.remove(group_ref);
        convo.scoped_groups.retain(|_, id| id != group_ref);
        if convo.group.as_ref().is_some_and(TabGroup::is_empty) {
            convo.group = None;
        }
        inner.remove_empty_convos();
        true
    }

    pub async fn tab_group_color(&self, convo_id: &ConvoId) -> Option<TabGroupColor> {
        self.group(convo_id).await.and_then(|group| group.color)
    }

    pub async fn set_tab_group_color(&self, convo_id: ConvoId, value: Option<TabGroupColor>) {
        self.update_group(&convo_id, |group| group.color = value)
            .await;
    }

    pub async fn tab_group_collapsed(&self, convo_id: &ConvoId) -> bool {
        self.group(convo_id)
            .await
            .is_some_and(|group| group.collapsed)
    }

    pub async fn set_tab_group_collapsed(&self, convo_id: ConvoId, collapsed: bool) {
        self.update_group(&convo_id, |group| {
            group.collapsed = collapsed && group.group_ref.is_some();
        })
        .await;
    }

    pub async fn set_tab_group_collapsed_if_current(
        &self,
        convo_id: &ConvoId,
        group_ref: &str,
        collapsed: bool,
    ) {
        let mut inner = self.inner.write().await;
        let Some(group) = inner
            .convos
            .get_mut(convo_id)
            .and_then(|convo| convo.group.as_mut())
        else {
            return;
        };
        if group.group_ref.as_deref() == Some(group_ref) {
            group.collapsed = collapsed;
            if let Some(retained) = inner
                .convos
                .get_mut(convo_id)
                .and_then(|convo| convo.retained_groups.get_mut(group_ref))
            {
                retained.collapsed = collapsed;
            }
        }
    }

    pub async fn set_tab_group(
        &self,
        convo_id: ConvoId,
        group_ref: Option<String>,
        color: Option<TabGroupColor>,
    ) {
        self.update_group(&convo_id, |group| {
            group.group_ref = group_ref;
            group.color = color;
            group.collapsed = false;
            if group.group_ref.is_none() {
                group.title.mark_synced();
            }
        })
        .await;
    }

    /// Installs a newly created group with the title already applied by Chromium.
    pub async fn set_tab_group_with_title(
        &self,
        convo_id: ConvoId,
        group_ref: String,
        color: TabGroupColor,
        title: String,
    ) {
        self.update_group(&convo_id, |group| {
            *group = TabGroup {
                group_ref: Some(group_ref),
                color: Some(color),
                collapsed: false,
                title: TitleSync::Synced(title),
                ..TabGroup::default()
            };
        })
        .await;
    }

    pub async fn tab_group_state(&self, convo_id: &ConvoId) -> Option<TabGroupState> {
        self.inner.read().await.convos.get(convo_id).map(|convo| {
            let group = convo.group.as_ref();
            TabGroupState {
                group_ref: group.and_then(|group| group.group_ref.clone()),
                color: group.and_then(|group| group.color),
                collapsed: group.is_some_and(|group| group.collapsed),
                desired_title: group
                    .and_then(|group| group.title.desired_title())
                    .map(str::to_string),
                title_sync_pending: group
                    .is_some_and(|group| matches!(&group.title, TitleSync::Pending(_))),
            }
        })
    }

    /// Records the authoritative title before any best-effort browser update.
    pub async fn set_desired_group_title(&self, convo_id: ConvoId, title: String) {
        self.update_group(&convo_id, |group| {
            group.title = if group.group_ref.is_some() {
                TitleSync::Pending(title.clone())
            } else {
                TitleSync::Synced(title.clone())
            };
        })
        .await;
        let mut inner = self.inner.write().await;
        if let Some(convo) = inner.convos.get_mut(&convo_id) {
            for group in convo.retained_groups.values_mut() {
                group.title = TitleSync::Pending(title.clone());
            }
        }
    }

    pub async fn pending_group_title(&self, convo_id: &ConvoId) -> Option<(String, String)> {
        let group = self.group(convo_id).await?;
        let TitleSync::Pending(title) = group.title else {
            return None;
        };
        Some((group.group_ref?, title))
    }

    pub async fn mark_group_title_synced(&self, convo_id: &ConvoId, group_ref: &str, title: &str) {
        self.update_group_by_ref(convo_id, group_ref, |group| {
            if matches!(&group.title, TitleSync::Pending(pending) if pending == title) {
                group.title = TitleSync::Synced(title.to_string());
            }
        })
        .await;
    }

    /// Moves a finished conversation's pages and tab groups to the conversation that continues
    /// it, so the successor works in the same group and sees those tabs as its own. Anything the
    /// successor already recorded wins.
    pub async fn transfer(&self, from: &ConvoId, to: &ConvoId) {
        let mut inner = self.inner.write().await;
        let Some(moved) = inner.convos.remove(from) else {
            return;
        };
        for page_id in &moved.pages {
            if inner.page_owners.get(page_id) == Some(from) {
                inner.page_owners.insert(page_id.clone(), to.clone());
            }
        }
        let successor = inner.convos.entry(to.clone()).or_default();
        successor.pages.extend(moved.pages);
        if successor.group.is_none() {
            successor.group = moved.group;
        }
        for (scope, group_ref) in moved.scoped_groups {
            successor.scoped_groups.entry(scope).or_insert(group_ref);
        }
        for (group_ref, group) in moved.retained_groups {
            successor.retained_groups.entry(group_ref).or_insert(group);
        }
    }

    /// Re-binds the given pages to `to` after a reconnect, when the caller proved
    /// continuity by naming `group_ref` (the same signal `correlate_group` trusts
    /// for target recovery; the caller gates on owning that group before calling).
    ///
    /// `pages` is the caller's own listing filtered to members of the group, so a
    /// page in another group of the same previous conversation is not swept up.
    /// Pages with no live claim (the in-memory store was lost to a server restart;
    /// the browser still lists them in the group) are claimed for `to` too. The
    /// group record moves with its pages when a conversation still holds it.
    /// Returns the pages whose owner actually changed (or was newly set).
    pub async fn reclaim_group(
        &self,
        group_ref: &str,
        to: &ConvoId,
        pages: &BTreeSet<PageId>,
    ) -> Vec<PageId> {
        let mut inner = self.inner.write().await;
        let mut record: Option<TabGroup> = None;
        for convo in inner.convos.values() {
            if let Some(group) = convo.retained_groups.get(group_ref) {
                record = Some(group.clone());
                break;
            }
            if convo
                .group
                .as_ref()
                .is_some_and(|group| group.group_ref.as_deref() == Some(group_ref))
            {
                record = convo.group.clone();
                break;
            }
        }
        let mut moved = Vec::new();
        for page_id in pages {
            match inner.page_owners.get(page_id).cloned() {
                Some(owner) if &owner == to => {}
                Some(owner) => {
                    if let Some(previous) = inner.convos.get_mut(&owner) {
                        previous.pages.remove(page_id);
                    }
                    inner.page_owners.insert(page_id.clone(), to.clone());
                    moved.push(page_id.clone());
                }
                None => {
                    inner.page_owners.insert(page_id.clone(), to.clone());
                    moved.push(page_id.clone());
                }
            }
        }
        if !pages.is_empty() {
            inner
                .convos
                .entry(to.clone())
                .or_default()
                .pages
                .extend(pages.iter().cloned());
            // Detach the group from every other conversation that holds it, then
            // install it (the moved record, or a bare ref when the store lost it
            // to a restart) on the reclaiming conversation.
            for (id, convo) in inner.convos.iter_mut() {
                if id == to {
                    continue;
                }
                convo.retained_groups.remove(group_ref);
                convo.scoped_groups.retain(|_, value| value != group_ref);
                if convo
                    .group
                    .as_ref()
                    .is_some_and(|group| group.group_ref.as_deref() == Some(group_ref))
                {
                    convo.group = None;
                }
            }
            let record = record.unwrap_or_else(|| TabGroup {
                group_ref: Some(group_ref.to_string()),
                ..TabGroup::default()
            });
            let target = inner.convos.entry(to.clone()).or_default();
            target
                .retained_groups
                .entry(group_ref.to_string())
                .or_insert_with(|| record.clone());
            if target.group.is_none() {
                target.group = Some(record);
            }
        }
        inner.remove_empty_convos();
        moved
    }

    /// Removes all durable ownership and tab-group state for a conversation.
    pub async fn forget(&self, convo_id: &ConvoId) {
        let mut inner = self.inner.write().await;
        if let Some(convo) = inner.convos.remove(convo_id) {
            for page_id in convo.pages {
                if inner.page_owners.get(&page_id) == Some(convo_id) {
                    inner.page_owners.remove(&page_id);
                }
            }
        }
    }
}

impl Inner {
    fn remove_empty_convos(&mut self) {
        self.convos.retain(|_, convo| {
            !convo.pages.is_empty() || convo.group.is_some() || !convo.retained_groups.is_empty()
        });
    }
}

#[cfg(test)]
mod tests {
    use super::PageOwnership;
    use crate::ids::ConvoId;

    use super::TabGroupColor;
    use browseros_core::PageId;
    use std::collections::BTreeSet;

    #[tokio::test]
    async fn group_operation_locks_are_reused_within_one_ownership_instance() {
        let ownership = PageOwnership::new();
        let convo = ConvoId::new("codex");

        let first = ownership.group_operation_lock(&convo).await;
        let second = ownership.group_operation_lock(&convo).await;

        assert!(std::sync::Arc::ptr_eq(&first, &second));
    }

    #[tokio::test]
    async fn group_operation_locks_are_isolated_between_ownership_instances() {
        let first_ownership = PageOwnership::new();
        let second_ownership = PageOwnership::new();
        let convo = ConvoId::new("codex");

        let first = first_ownership.group_operation_lock(&convo).await;
        let second = second_ownership.group_operation_lock(&convo).await;

        assert!(!std::sync::Arc::ptr_eq(&first, &second));
    }

    #[tokio::test]
    async fn dropped_group_operation_locks_are_replaced() {
        let ownership = PageOwnership::new();
        let convo = ConvoId::new("codex");
        let first = ownership.group_operation_lock(&convo).await;
        let dropped = std::sync::Arc::downgrade(&first);
        drop(first);

        let replacement = ownership.group_operation_lock(&convo).await;

        assert!(dropped.upgrade().is_none());
        assert_eq!(std::sync::Arc::strong_count(&replacement), 1);
    }

    #[tokio::test]
    async fn page_ownership_moves_between_convo_ids() {
        let ownership = PageOwnership::new();
        let codex = ConvoId::new("codex");
        let cowork = ConvoId::new("cowork");

        ownership.claim_page(codex.clone(), PageId(1)).await;
        ownership.claim_page(cowork.clone(), PageId(1)).await;

        assert_eq!(ownership.owner_of_page(&PageId(1)).await, Some(cowork));
        assert!(ownership.owned_pages(&codex).await.is_empty());
    }

    #[tokio::test]
    async fn prune_missing_pages_removes_stale_page_owners() {
        let ownership = PageOwnership::new();
        let codex = ConvoId::new("codex");
        ownership.claim_page(codex.clone(), PageId(1)).await;
        ownership.claim_page(codex.clone(), PageId(2)).await;

        let stale = ownership
            .prune_missing_pages(&BTreeSet::from([PageId(2)]))
            .await;

        assert_eq!(stale, vec![PageId(1)]);
        assert_eq!(
            ownership.owned_pages(&codex).await,
            BTreeSet::from([PageId(2)])
        );
    }

    #[tokio::test]
    async fn tab_group_state_survives_empty_page_set() {
        let ownership = PageOwnership::new();
        let codex = ConvoId::new("codex");
        ownership.claim_page(codex.clone(), PageId(1)).await;
        ownership
            .set_tab_group(
                codex.clone(),
                Some("group-1".to_string()),
                Some(TabGroupColor::Purple),
            )
            .await;

        ownership.remove_page(&PageId(1)).await;

        assert_eq!(
            ownership.tab_group_ref(&codex).await.as_deref(),
            Some("group-1")
        );
        assert_eq!(
            ownership.tab_group_color(&codex).await,
            Some(TabGroupColor::Purple)
        );
        assert!(!ownership.tab_group_collapsed(&codex).await);
    }

    #[tokio::test]
    async fn claim_if_unowned_keeps_an_existing_owner() {
        let ownership = PageOwnership::new();
        let codex = ConvoId::new("codex");
        let cowork = ConvoId::new("cowork");
        ownership.claim_page(codex.clone(), PageId(1)).await;

        ownership
            .claim_page_if_unowned(cowork.clone(), PageId(1))
            .await;
        ownership
            .claim_page_if_unowned(cowork.clone(), PageId(2))
            .await;

        assert_eq!(ownership.owner_of_page(&PageId(1)).await, Some(codex));
        assert_eq!(ownership.owner_of_page(&PageId(2)).await, Some(cowork));
    }

    #[tokio::test]
    async fn forget_drops_pages_and_group_state() {
        let ownership = PageOwnership::new();
        let codex = ConvoId::new("codex");
        ownership.claim_page(codex.clone(), PageId(1)).await;
        ownership
            .set_tab_group(
                codex.clone(),
                Some("group-1".to_string()),
                Some(TabGroupColor::Purple),
            )
            .await;

        ownership.forget(&codex).await;

        assert_eq!(ownership.owner_of_page(&PageId(1)).await, None);
        assert!(ownership.owned_pages(&codex).await.is_empty());
        assert_eq!(ownership.tab_group_ref(&codex).await, None);
    }

    #[tokio::test]
    async fn collapsed_state_requires_a_live_group_ref() {
        let ownership = PageOwnership::new();
        let codex = ConvoId::new("codex");
        ownership
            .set_tab_group_ref(codex.clone(), Some("group-1".to_string()))
            .await;
        ownership.set_tab_group_collapsed(codex.clone(), true).await;
        assert!(ownership.tab_group_collapsed(&codex).await);

        ownership.set_tab_group_ref(codex.clone(), None).await;

        assert!(!ownership.tab_group_collapsed(&codex).await);
    }

    #[tokio::test]
    async fn matching_group_clear_preserves_replacement_identity() {
        let ownership = PageOwnership::new();
        let codex = ConvoId::new("codex");
        ownership
            .set_tab_group_with_title(
                codex.clone(),
                "group-1".to_string(),
                TabGroupColor::Purple,
                "codex/first".to_string(),
            )
            .await;
        ownership.set_tab_group_collapsed(codex.clone(), true).await;
        ownership
            .set_desired_group_title(codex.clone(), "codex/renamed".to_string())
            .await;

        assert!(
            ownership
                .clear_tab_group_ref_if_current(&codex, "group-1")
                .await
        );
        let cleared = ownership
            .tab_group_state(&codex)
            .await
            .unwrap_or_else(|| unreachable!());
        assert_eq!(cleared.group_ref, None);
        assert!(!cleared.collapsed);
        assert_eq!(cleared.desired_title.as_deref(), Some("codex/renamed"));
        assert!(!cleared.title_sync_pending);

        ownership
            .set_tab_group_with_title(
                codex.clone(),
                "group-2".to_string(),
                TabGroupColor::Blue,
                "codex/replacement".to_string(),
            )
            .await;

        assert!(
            !ownership
                .clear_tab_group_ref_if_current(&codex, "group-1")
                .await
        );
        let replacement = ownership
            .tab_group_state(&codex)
            .await
            .unwrap_or_else(|| unreachable!());
        assert_eq!(replacement.group_ref.as_deref(), Some("group-2"));
        assert_eq!(replacement.color, Some(TabGroupColor::Blue));
        assert_eq!(
            replacement.desired_title.as_deref(),
            Some("codex/replacement")
        );
    }

    #[tokio::test]
    async fn desired_title_stays_pending_until_matching_group_sync() {
        let ownership = PageOwnership::new();
        let codex = ConvoId::new("codex");
        ownership
            .set_desired_group_title(codex.clone(), "codex/first".to_string())
            .await;
        assert_eq!(ownership.pending_group_title(&codex).await, None);
        ownership
            .set_tab_group_with_title(
                codex.clone(),
                "group-1".to_string(),
                TabGroupColor::Purple,
                "codex/first".to_string(),
            )
            .await;
        ownership
            .set_desired_group_title(codex.clone(), "codex/second".to_string())
            .await;
        assert_eq!(
            ownership.pending_group_title(&codex).await,
            Some(("group-1".to_string(), "codex/second".to_string()))
        );

        ownership
            .mark_group_title_synced(&codex, "group-1", "codex/first")
            .await;
        assert!(
            ownership
                .tab_group_state(&codex)
                .await
                .is_some_and(|state| state.title_sync_pending)
        );
        ownership
            .mark_group_title_synced(&codex, "group-1", "codex/second")
            .await;
        assert!(
            ownership
                .tab_group_state(&codex)
                .await
                .is_some_and(|state| !state.title_sync_pending)
        );
    }

    /// Reconnect recovery: the previous conversation's pages in the named group
    /// (and only those) become the successor's, the group record moves with its
    /// desired title, and a page whose claim was lost to a restart is claimed.
    #[tokio::test]
    async fn reclaim_group_moves_only_the_named_groups_pages() {
        let ownership = PageOwnership::new();
        let previous = ConvoId::new("codex-old");
        let successor = ConvoId::new("codex-new");
        let other = ConvoId::new("cowork-other");
        for page in [PageId(1), PageId(2), PageId(3)] {
            ownership.claim_page(previous.clone(), page).await;
        }
        ownership.claim_page(other.clone(), PageId(9)).await;
        ownership
            .set_tab_group_with_title(
                previous.clone(),
                "group-1".to_string(),
                TabGroupColor::Purple,
                "codex/research".to_string(),
            )
            .await;

        // Listing evidence: pages 1-2 sit in group-1, page 4 lost its claim to a
        // restart, page 3 belongs to the same previous conversation but was
        // dragged elsewhere (not in the reclaim set).
        let in_group = BTreeSet::from([PageId(1), PageId(2), PageId(4)]);
        let moved = ownership
            .reclaim_group("group-1", &successor, &in_group)
            .await;

        assert_eq!(moved, vec![PageId(1), PageId(2), PageId(4)]);
        for page in [PageId(1), PageId(2), PageId(4)] {
            assert_eq!(
                ownership.owner_of_page(&page).await,
                Some(successor.clone()),
                "page {page:?} reclaimed"
            );
        }
        assert_eq!(
            ownership.owner_of_page(&PageId(3)).await,
            Some(previous.clone()),
            "a page outside the reclaim set keeps its owner"
        );
        assert_eq!(
            ownership.tab_group_ref(&successor).await.as_deref(),
            Some("group-1")
        );
        assert_eq!(
            ownership
                .tab_group_state(&successor)
                .await
                .unwrap_or_else(|| unreachable!())
                .desired_title
                .as_deref(),
            Some("codex/research")
        );
        assert_eq!(ownership.tab_group_ref(&previous).await, None);

        // Reclaiming again under the same owner changes nothing.
        assert!(
            ownership
                .reclaim_group("group-1", &successor, &in_group)
                .await
                .is_empty()
        );
    }
}
