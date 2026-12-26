//! Live tracking of tabs currently showing a person-only page (`file:` or BrowserOS cockpit /
//! new-tab page), updated by the target watcher on every target creation, target info change, and
//! main-frame navigation. Used by `OpScope` and `OpPage` to stop in-flight operations before they
//! install a world, evaluate script, or send input when a tab navigates onto a refused document
//! (for example via the page's own `history.back()`).

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use browseros_core::{TabId, TargetId};

use crate::url_scheme::{self, RefusedPage};

/// Tabs and targets whose latest observed URL is refused by [`url_scheme::refused_page_kind`].
#[derive(Debug, Default)]
pub(crate) struct RefusedTabs {
    state: Mutex<State>,
}

#[derive(Debug, Default)]
struct State {
    /// Latest refused status by CDP target id, with the tab id when known.
    by_target: HashMap<TargetId, (Option<TabId>, RefusedPage)>,
    /// Latest refused status by native tab id.
    by_tab: HashMap<TabId, RefusedPage>,
}

impl RefusedTabs {
    /// Records the latest URL observed for `target` (and optional `tab`).
    /// Empty URLs leave any prior refusal untouched until Chromium reports a concrete URL.
    pub(crate) fn note(&self, target: &TargetId, tab: Option<TabId>, url: &str) {
        if url.is_empty() {
            return;
        }
        let kind = url_scheme::refused_page_kind(url);
        let mut state = self.lock();
        if let Some(kind) = kind {
            let effective_tab = tab.or_else(|| state.by_target.get(target).and_then(|(t, _)| *t));
            state
                .by_target
                .insert(target.clone(), (effective_tab, kind));
            if let Some(tab) = effective_tab {
                state.by_tab.insert(tab, kind);
            }
        } else {
            let old_tab = state.by_target.remove(target).and_then(|(t, _)| t);
            let effective_tab = tab.or(old_tab);
            if let Some(tab) = effective_tab
                && !state
                    .by_target
                    .values()
                    .any(|(known, _)| *known == Some(tab))
            {
                state.by_tab.remove(&tab);
            }
        }
    }

    /// Drops tracking for a destroyed target.
    pub(crate) fn forget(&self, target: &TargetId) {
        let mut state = self.lock();
        if let Some((Some(tab), _)) = state.by_target.remove(target)
            && !state
                .by_target
                .values()
                .any(|(known, _)| *known == Some(tab))
        {
            state.by_tab.remove(&tab);
        }
    }

    /// Drops all entries after a browser reconnect (where tab ids may repeat).
    pub(crate) fn clear(&self) {
        let mut state = self.lock();
        state.by_target.clear();
        state.by_tab.clear();
    }

    /// Refusal kind for `target`, if its latest observed URL is refused.
    #[must_use]
    pub(crate) fn of_target(&self, target: &TargetId) -> Option<RefusedPage> {
        self.lock().by_target.get(target).map(|(_, kind)| *kind)
    }

    /// Refusal kind for `tab`, if its latest observed URL is refused.
    #[must_use]
    pub(crate) fn of_tab(&self, tab: TabId) -> Option<RefusedPage> {
        self.lock().by_tab.get(&tab).copied()
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use browseros_core::{TabId, TargetId};

    use super::RefusedTabs;
    use crate::url_scheme::RefusedPage;

    #[test]
    fn tests_that_refused_tabs_track_transitions_and_forget_on_close() {
        let tabs = RefusedTabs::default();
        let target = TargetId("target-7".to_owned());
        let tab = TabId(7);

        tabs.note(&target, Some(tab), "https://site.test/");
        assert_eq!(tabs.of_target(&target), None);
        assert_eq!(tabs.of_tab(tab), None);

        tabs.note(
            &target,
            Some(tab),
            "chrome-extension://pjimfkbpehlcllblajnpfamdfjhhlgkc/newtab.html",
        );
        assert_eq!(tabs.of_target(&target), Some(RefusedPage::Cockpit));
        assert_eq!(tabs.of_tab(tab), Some(RefusedPage::Cockpit));

        // An empty URL must not clear an active refusal.
        tabs.note(&target, None, "");
        assert_eq!(tabs.of_tab(tab), Some(RefusedPage::Cockpit));

        // Navigating to an allowed web URL clears the refusal.
        tabs.note(&target, None, "https://example.com/");
        assert_eq!(tabs.of_target(&target), None);
        assert_eq!(tabs.of_tab(tab), None);

        // Refusing again and destroying the target forgets it.
        tabs.note(&target, Some(tab), "file:///etc/hosts");
        assert_eq!(tabs.of_tab(tab), Some(RefusedPage::File));
        tabs.forget(&target);
        assert_eq!(tabs.of_target(&target), None);
        assert_eq!(tabs.of_tab(tab), None);
    }
}
