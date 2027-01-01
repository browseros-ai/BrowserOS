//! One run's Playwright state, owned by the host so it lives exactly as long as the run.

mod navigation_publications;
mod opened_tabs;

use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, PoisonError, OnceLock};

use browseros_core::{TabId, TargetId};
use navigation_publications::NavigationPublications;
pub(crate) use opened_tabs::OpenedTabs;
use tokio::sync::oneshot;

use crate::DownloadFacts;
use crate::events::{RunDownloads, RunEvents};
use crate::locator_handler::LocatorHandlers;
use crate::object_group::ObjectGroup;
use crate::page::{FrameRoutes, InitScripts};
use crate::snapshot::{PendingBaselines, SnapshotCalls};

/// How many unanswered frame sync waiters one run retains (`NEO_STALLED_FRAMES_CAP`).
const DEFAULT_STALLED_FRAMES_CAP: usize = 64;

fn stalled_frames_cap() -> usize {
    static CAP: OnceLock<usize> = OnceLock::new();
    *CAP.get_or_init(|| {
        std::env::var("NEO_STALLED_FRAMES_CAP")
            .ok()
            .and_then(|raw| raw.trim().parse::<usize>().ok())
            .filter(|value| *value > 0)
            .unwrap_or(DEFAULT_STALLED_FRAMES_CAP)
    })
}

/// Bounded map of per-tab unanswered frame sync replies. Evicts the oldest waiter when capped;
/// replacing a tab's waiter keeps its place.
#[derive(Debug, Default)]
pub(crate) struct StalledFrames {
    frames: HashMap<TargetId, oneshot::Receiver<()>>,
    order: VecDeque<TargetId>,
}

impl StalledFrames {
    pub(crate) fn len(&self) -> usize {
        self.frames.len()
    }

    pub(crate) fn get_mut(&mut self, target: &TargetId) -> Option<&mut oneshot::Receiver<()>> {
        self.frames.get_mut(target)
    }

    pub(crate) fn remove(&mut self, target: &TargetId) -> Option<oneshot::Receiver<()>> {
        let removed = self.frames.remove(target);
        if removed.is_some() {
            self.order.retain(|queued| queued != target);
        }
        removed
    }

    pub(crate) fn insert(
        &mut self,
        target: TargetId,
        reply: oneshot::Receiver<()>,
    ) -> Option<oneshot::Receiver<()>> {
        if let Some(previous) = self.frames.insert(target.clone(), reply) {
            return Some(previous);
        }
        let cap = stalled_frames_cap();
        while self.frames.len() > cap {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.frames.remove(&oldest);
        }
        self.order.push_back(target);
        None
    }
}

/// One run's Playwright state: event cursors, navigation publication receipts, discovered
/// frame endpoints, retained element objects, downloads, init scripts, what its snapshots
/// tell the run's reply, and the tabs it opened. The host creates it
/// with `Default`, keeps it in its run slot and drops it with the run; the crate reaches it through
/// `OpEnv::run_state`. Opaque, so its contents can change without the host noticing.
///
/// The event hub holds runs weakly, so dropping this is how a run's listeners and the dialogs
/// held for them go away.
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct RunState {
    pub(crate) events: RunEvents,
    pub(crate) navigation_publications: NavigationPublications,
    pub(crate) frames: FrameRoutes,
    /// An unanswered frame synchronization on each tab. Scoped to this run so a slow page
    /// cannot shorten another script's first read; bounded and pruned so closed tabs do not
    /// keep replies alive.
    pub(crate) stalled_frames: Mutex<StalledFrames>,
    /// Returned tags and chooser inputs retained until the script and all its handles end.
    pub(crate) objects: ObjectGroup,
    /// The run's init scripts. Dropping them starts removing each from the tab it was added to,
    /// fencing that tab until the removal ends, which is how a script ends with the run that
    /// registered it.
    pub(crate) init_scripts: InitScripts,
    pub(crate) downloads: RunDownloads,
    /// `page.addLocatorHandler` registrations; dropping them wakes any action still paused.
    pub(crate) locator_handlers: LocatorHandlers,
    /// The tabs whose whole-page v1 snapshot, taken without `delta`, found a stored baseline of
    /// the same tab and document (`page.snapshotPending`): each could have been a delta. In the
    /// order first seen, each once.
    full_snapshot_repeats: Mutex<Vec<TabId>>,
    /// The run's whole-page v1 texts, which become baselines only when the run ends with them in
    /// the caller's hands ([`RunState::settle_snapshot_baselines`]).
    pub(crate) pending_baselines: PendingBaselines,
    /// The run's whole-page snapshot calls and when each one's timeout passes: the baseline ops
    /// after a tree are held to their own call's, by Rust's clock alone.
    pub(crate) snapshot_calls: SnapshotCalls,
    /// The tabs the run opened and the tabs that issued refs through a snapshot or `ref()`.
    /// A failed ref on a new tab that has issued none gets the other-tab diagnostic.
    pub(crate) opened_tabs: OpenedTabs,
}

impl RunState {
    /// How many `events.next` replies the run's pump has been given. The host reads it as each op
    /// ends and that op's reply carries it (`pumped`); the prelude holds the op's result until it
    /// has dispatched as many pump replies, so the listeners for events an op waited on
    /// (`Playwright::events_before_reply`) run before the script resumes past the op, however the
    /// host's promises settle. Every reply counted here exists, so that hold always ends.
    #[must_use]
    pub fn pump_replies(&self) -> u64 {
        self.events.pump_replies()
    }

    /// Navigation publication identities whose requested document reached its load state.
    /// The bridge combines these with fully settled native replies; a genuinely pending
    /// document never makes a later evaluate wait for it.
    #[must_use]
    pub fn completed_navigation_loads(&self) -> Vec<u64> {
        self.navigation_publications.ready()
    }

    /// Every download a `download` event handed this run, in the order it first saw each (the
    /// run's download index), as the browser last reported it. The host reads it after the run's
    /// ops drained and before it drops the state, to keep the finished files with the run.
    #[must_use]
    pub fn downloads(&self) -> Vec<DownloadFacts> {
        self.downloads.facts()
    }

    /// The tabs this run snapshotted in full while a stored baseline of the same tab and document
    /// was there, so `{ delta: true }` would have printed only what changed. The host reads it
    /// once the run's ops drained and decides the reply's tip; the crate keeps no count of tips.
    #[must_use]
    pub fn full_snapshot_repeats(&self) -> Vec<TabId> {
        self.full_snapshot_repeats
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// How many unanswered frame synchronizations this run currently retains.
    #[must_use]
    pub fn stalled_frame_count(&self) -> usize {
        self.stalled_frames
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    /// Drops every unanswered frame waiter, e.g. when the run's tabs close.
    pub fn clear_stalled_frames(&self) {
        let mut frames = self
            .stalled_frames
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        frames.frames.clear();
        frames.order.clear();
    }

    /// `tab` goes on [`RunState::full_snapshot_repeats`], once.
    pub(crate) fn note_full_snapshot_repeat(&self, tab: TabId) {
        let mut tabs = self
            .full_snapshot_repeats
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !tabs.contains(&tab) {
            tabs.push(tab);
        }
    }

    /// Ends the run's whole-page snapshot texts, once its ops drained and its reply is built. When
    /// `ended_ok` (the run returned a value), each tab's last text whose returned string `given`
    /// finds in what the caller got (a string of the returned value, or a console line) becomes
    /// that tab's baseline for later deltas; every other text is dropped. A host that never
    /// calls it never stores a baseline, so every delta comes back whole.
    pub fn settle_snapshot_baselines(&self, ended_ok: bool, given: &dyn Fn(&str) -> bool) {
        self.pending_baselines.settle(ended_ok, given);
    }

    /// Starts removing every init script and binding the run registered, from every tab, and
    /// returns without waiting for any renderer. The host calls it after the run's ops drained
    /// and before it answers. Each removal holds its tab's fence until it ends (answered,
    /// failed, the tab closed, or its renderer crashed), and the next op admitted on that tab,
    /// by any run, waits for it, so a later run never loads this run's script or calls its
    /// binding, while a run whose last op was on a healthy tab answers at once. An owner's own
    /// navigation on that tab before the browser applies the already-sent removal can run the
    /// script once. Whatever this does not reach (a straggling op's add) is removed, and fenced
    /// the same way, when the state drops. Needs a tokio runtime, as `Playwright::new` does.
    pub fn remove_init_scripts(&self) {
        self.init_scripts.remove_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stalled_frames_are_bounded_and_cleared() {
        let state = RunState::default();
        for index in 0..200 {
            let (sender, receiver) = oneshot::channel();
            std::mem::forget(sender);
            state
                .stalled_frames
                .lock()
                .unwrap()
                .insert(TargetId(format!("target-{index}")), receiver);
        }
        let cap = stalled_frames_cap();
        assert!(cap > 0);
        assert!(state.stalled_frame_count() <= cap);
        assert_eq!(state.stalled_frame_count(), cap);
        // Replacing an existing waiter keeps its place and does not grow the map.
        let (sender, receiver) = oneshot::channel();
        let replaced = state
            .stalled_frames
            .lock()
            .unwrap()
            .insert(TargetId("target-199".to_string()), receiver);
        drop(sender);
        assert!(replaced.is_some());
        assert!(state.stalled_frame_count() <= cap);

        state.clear_stalled_frames();
        assert_eq!(state.stalled_frame_count(), 0);
    }
}
