use crate::ids::ConvoId;
use browseros_core::{BrowserProfileId, PageId, WindowId};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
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

/// Popup inheritance records ownership before the SDK census can check placement.
/// Keep that one remaining check with the page through transfer, pruning and close.
#[derive(Debug, PartialEq, Eq)]
enum Placement {
    PendingPopup,
    Handled,
}

#[derive(Debug, Default)]
struct ConvoTabs {
    pages: BTreeMap<PageId, Placement>,
    group: Option<TabGroup>,
    /// Stable placement for each captured profile/window, independent of rebind revision.
    scoped_groups: HashMap<ScopedGroupKey, String>,
    /// Native tab-group titles keyed by originating profile and optional strict window pin,
    /// separate from the conversation-wide cockpit label so another profile's first group
    /// never inherits an unrelated profile's or pinned window's task name.
    scoped_titles: HashMap<TitleScope, String>,
    /// Keep every native group independently of placement pointers. Explicitly
    /// borrowing another group in the same window must not orphan an earlier owned one.
    retained_groups: BTreeMap<String, TabGroup>,
}

/// Originating profile and optional strict window pin for a native tab-group title.
#[derive(Debug, Clone, Eq, PartialEq, Hash)]
pub(crate) struct TitleScope {
    pub browser_profile_id: BrowserProfileId,
    pub pinned_window: Option<WindowId>,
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
    /// Native profile that actually owns this group's window/tabs, retained even when first-claim
    /// grouping ran through an unbound view so profile-scoped naming never crosses profiles.
    pub(crate) profile_id: Option<BrowserProfileId>,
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
    pub(crate) fn effective_profile_id(&self) -> Option<&BrowserProfileId> {
        self.scope
            .as_ref()
            .and_then(|scope| scope.browser_profile_id.as_ref())
            .or(self.profile_id.as_ref())
    }

    pub(crate) fn effective_window_id(&self) -> Option<WindowId> {
        self.scope
            .as_ref()
            .map(|scope| scope.window_id)
            .or(self.window_id)
    }

    /// Whether this native group belongs to `scope_filter` for title updates and pending
    /// retries. Borrowed groups are never retitled.
    pub(crate) fn matches_title_scope(
        &self,
        scope_filter: Option<(&BrowserProfileId, Option<WindowId>)>,
    ) -> bool {
        if self.borrowed {
            return false;
        }
        match scope_filter {
            Some((profile_id, pinned_window)) => {
                self.effective_profile_id() == Some(profile_id)
                    && pinned_window.is_none_or(|pin| self.effective_window_id() == Some(pin))
            }
            None => self.effective_profile_id().is_none(),
        }
    }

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
            .insert(page_id, Placement::Handled);
        inner.remove_empty_convos();
    }

    /// Inherit a popup from its opener only if no conversation already owns it.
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
            .insert(page_id, Placement::PendingPopup);
    }

    /// Consume the popup's placement opportunity even when the browser has
    /// already grouped it. A later ungrouping must survive the next census.
    pub(crate) async fn take_popup_placement(&self, convo_id: &ConvoId, page_id: &PageId) -> bool {
        let mut inner = self.inner.write().await;
        let Some(placement) = inner
            .convos
            .get_mut(convo_id)
            .and_then(|tabs| tabs.pages.get_mut(page_id))
        else {
            return false;
        };
        std::mem::replace(placement, Placement::Handled) == Placement::PendingPopup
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
            .map(|convo| convo.pages.keys().cloned().collect())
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

    /// Records the authoritative title before any best-effort browser update for unbound/legacy
    /// groups without a saved profile identity.
    pub async fn set_desired_group_title(&self, convo_id: ConvoId, title: String) {
        let mut inner = self.inner.write().await;
        let convo = inner.convos.entry(convo_id).or_default();
        match convo.group.as_mut() {
            Some(group) if group.group_ref.is_some() => {
                if group.matches_title_scope(None) {
                    group.title = TitleSync::Pending(title.clone());
                }
            }
            Some(group) => {
                group.title = TitleSync::Synced(title.clone());
            }
            None => {
                convo.group = Some(TabGroup {
                    title: TitleSync::Synced(title.clone()),
                    ..TabGroup::default()
                });
            }
        }
        for group in convo.retained_groups.values_mut() {
            if group.matches_title_scope(None) {
                group.title = TitleSync::Pending(title.clone());
            }
        }
    }

    /// Records the authoritative title only for non-borrowed native groups admitted by
    /// current live placement (`live_admitted_groups`, when available) or the fallback
    /// `(profile_id, pinned_window)` scope, and stores the local title for future first-group
    /// creation in that scope so another profile's or pinned window's groups stay isolated.
    pub(crate) async fn set_desired_group_title_in_scope(
        &self,
        convo_id: ConvoId,
        title: String,
        profile_id: &BrowserProfileId,
        pinned_window: Option<WindowId>,
        live_admitted_groups: Option<&HashSet<String>>,
    ) {
        let scope_filter = Some((profile_id, pinned_window));
        let matches = |group: &TabGroup| match live_admitted_groups {
            Some(admitted) => {
                !group.borrowed
                    && group
                        .group_ref
                        .as_deref()
                        .is_some_and(|id| admitted.contains(id))
            }
            None => group.matches_title_scope(scope_filter),
        };
        let mut inner = self.inner.write().await;
        let convo = inner.convos.entry(convo_id).or_default();
        if pinned_window.is_none() {
            // An unpinned profile-wide rename supersedes earlier single-window titles
            // inside that same profile without touching any other profile.
            convo
                .scoped_titles
                .retain(|scope, _| scope.browser_profile_id != *profile_id);
        }
        convo.scoped_titles.insert(
            TitleScope {
                browser_profile_id: profile_id.clone(),
                pinned_window,
            },
            title.clone(),
        );
        match convo.group.as_mut() {
            Some(group) if group.group_ref.is_some() => {
                if matches(group) {
                    group.title = TitleSync::Pending(title.clone());
                }
            }
            Some(group) => {
                group.title = TitleSync::Synced(title.clone());
            }
            None => {
                convo.group = Some(TabGroup {
                    title: TitleSync::Synced(title.clone()),
                    ..TabGroup::default()
                });
            }
        }
        for group in convo.retained_groups.values_mut() {
            if matches(group) {
                group.title = TitleSync::Pending(title.clone());
            }
        }
    }

    /// Resolves a local native tab-group title for `profile_id` and `window_id` under
    /// `pinned_window`, preferring an exact window-pinned title and falling back only to an
    /// unpinned title for the same profile. Never reads another profile's or pinned window's title.
    pub(crate) async fn scoped_group_title(
        &self,
        convo_id: &ConvoId,
        profile_id: &BrowserProfileId,
        window_id: WindowId,
        pinned_window: Option<WindowId>,
    ) -> Option<String> {
        let inner = self.inner.read().await;
        let convo = inner.convos.get(convo_id)?;
        let exact_window = pinned_window.unwrap_or(window_id);
        convo
            .scoped_titles
            .get(&TitleScope {
                browser_profile_id: profile_id.clone(),
                pinned_window: Some(exact_window),
            })
            .or_else(|| {
                convo.scoped_titles.get(&TitleScope {
                    browser_profile_id: profile_id.clone(),
                    pinned_window: None,
                })
            })
            .cloned()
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
        for page_id in moved.pages.keys() {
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
        for (scope, title) in moved.scoped_titles {
            successor.scoped_titles.entry(scope).or_insert(title);
        }
        for (group_ref, group) in moved.retained_groups {
            successor.retained_groups.entry(group_ref).or_insert(group);
        }
    }

    /// Removes all durable ownership and tab-group state for a conversation.
    pub async fn forget(&self, convo_id: &ConvoId) {
        let mut inner = self.inner.write().await;
        if let Some(convo) = inner.convos.remove(convo_id) {
            for page_id in convo.pages.into_keys() {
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
            !convo.pages.is_empty()
                || convo.group.is_some()
                || !convo.retained_groups.is_empty()
                || !convo.scoped_titles.is_empty()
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

    #[tokio::test]
    async fn scoped_titles_isolate_profiles_and_strict_window_pins() {
        let ownership = PageOwnership::new();
        let convo = ConvoId::new("codex");
        let default = browseros_core::BrowserProfileId::from("prof-default".to_string());
        let work = browseros_core::BrowserProfileId::from("prof-work".to_string());

        ownership
            .set_desired_group_title_in_scope(
                convo.clone(),
                "codex/default-atlas".to_string(),
                &default,
                None,
                None,
            )
            .await;
        ownership
            .set_desired_group_title_in_scope(
                convo.clone(),
                "codex/work-almanac".to_string(),
                &work,
                None,
                None,
            )
            .await;
        assert_eq!(
            ownership
                .scoped_group_title(&convo, &default, browseros_core::WindowId(10), None)
                .await
                .as_deref(),
            Some("codex/default-atlas")
        );
        assert_eq!(
            ownership
                .scoped_group_title(&convo, &work, browseros_core::WindowId(20), None)
                .await
                .as_deref(),
            Some("codex/work-almanac")
        );
        assert_eq!(
            ownership
                .scoped_group_title(
                    &convo,
                    &browseros_core::BrowserProfileId::from("prof-other".to_string()),
                    browseros_core::WindowId(30),
                    None,
                )
                .await,
            None
        );

        // A strict window pin stores locally without leaking to another window in the same profile.
        ownership
            .set_desired_group_title_in_scope(
                convo.clone(),
                "codex/only-ten".to_string(),
                &default,
                Some(browseros_core::WindowId(10)),
                None,
            )
            .await;
        assert_eq!(
            ownership
                .scoped_group_title(
                    &convo,
                    &default,
                    browseros_core::WindowId(10),
                    Some(browseros_core::WindowId(10)),
                )
                .await
                .as_deref(),
            Some("codex/only-ten")
        );
        assert_eq!(
            ownership
                .scoped_group_title(
                    &convo,
                    &default,
                    browseros_core::WindowId(11),
                    Some(browseros_core::WindowId(11)),
                )
                .await
                .as_deref(),
            Some("codex/default-atlas")
        );

        // An unpinned profile-wide rename supersedes earlier pinned titles in that profile only.
        ownership
            .set_desired_group_title_in_scope(
                convo.clone(),
                "codex/default-fresh".to_string(),
                &default,
                None,
                None,
            )
            .await;
        assert_eq!(
            ownership
                .scoped_group_title(
                    &convo,
                    &default,
                    browseros_core::WindowId(10),
                    Some(browseros_core::WindowId(10)),
                )
                .await
                .as_deref(),
            Some("codex/default-fresh")
        );
        assert_eq!(
            ownership
                .scoped_group_title(&convo, &work, browseros_core::WindowId(20), None)
                .await
                .as_deref(),
            Some("codex/work-almanac")
        );

        // Transfer preserves scoped titles for the successor conversation.
        let successor = ConvoId::new("codex-next");
        ownership.transfer(&convo, &successor).await;
        assert_eq!(
            ownership
                .scoped_group_title(&successor, &work, browseros_core::WindowId(20), None)
                .await
                .as_deref(),
            Some("codex/work-almanac")
        );
    }
}
